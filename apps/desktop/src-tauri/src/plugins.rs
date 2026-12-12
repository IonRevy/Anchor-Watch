//! Plugins as the app sees them (`aw-plugin` reads the files): the installed ones in
//! `%APPDATA%\Anchor Watch\plugins\<id>.awp`, and the ones in developer mode: plugins
//! read from where they are made, not copied into the app (`plugins.dev`, added from the
//! Plugins page: an `.awp` where the developer's build leaves it, or the folder of its
//! files; in a debug build also the folders `AW_PLUGIN_DEV` names, separated by `;`). One
//! in developer mode wins over an installed copy with the same id, and is read again
//! when its row's reload is pressed, so a new build shows without adding it again or
//! restarting anything.
//!
//! The app keeps six things for each, in the settings database, all by plugin id:
//! - whether it is on (`plugins.on`);
//! - the plugin's own settings the user changed (`plugins.settings`: key to value);
//! - what each of its parts starts with where it is used (`plugins.parts`: part id to key
//!   to value). Each use's own values live with the use (a filter's with its effect in the
//!   Studio's scenes);
//! - what its dependency check said, with the plugin's fingerprint (`plugins.checks`);
//! - the rows of the lists it declares (`plugins.lists`);
//! - the texts the user set for its parts (`plugins.texts`: part id to key to text).
//!
//! A seventh key, `plugins.dev`, holds where the plugins in developer mode are, and an
//! eighth, `plugins.authors`, the key each installed plugin's id was first signed with.
//!
//! An installed plugin is signed (`aw_plugin::sign`), by the key its id belongs to: one
//! that is not signed, was changed after signing, or is signed by another key than the
//! one remembered for its id is listed as not loaded, with why. Plugins in developer
//! mode are their author's work in progress and are not asked for a signature.
//!
//! A plugin carries the program that checks its dependencies; the app cannot look for
//! them itself. Checks run only from Settings › System › Plugins (`check_plugins`), and
//! one that passed is not run again until the plugin changes, so a long list of plugins
//! costs nothing at start or when the page opens. A plugin that has not passed is checked
//! again each time the page opens, so installing what was missing clears it. While a
//! dependency the whole plugin needs is missing, the plugin cannot be turned on; one that
//! only some parts need takes only those parts away.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use std::sync::Weak;

use aw_canvas::{HelperLink, HelperState, PluginHelper, PluginPart, PluginShader, PluginValue};
use aw_plugin::check::{self, Answer, Need};
use aw_plugin::helper::{Helper, Session, ToHelper};
use aw_plugin::{DependencyKind, Kind, Plugin, Refused, Setting, platform};
use serde::{Deserialize, Serialize};
use tauri::State;
use tauri::ipc::{InvokeBody, Request};

use crate::settings::Settings;

const ON: &str = "plugins.on";
const SETTINGS: &str = "plugins.settings";
const PARTS: &str = "plugins.parts";
const CHECKS: &str = "plugins.checks";
const LISTS: &str = "plugins.lists";
const TEXTS: &str = "plugins.texts";
/// The folders of the plugins in developer mode.
const DEV: &str = "plugins.dev";
/// Whose key each installed plugin was signed with when it was first taken in, by plugin
/// id: no other key is taken for that id after.
const AUTHORS: &str = "plugins.authors";

/// The key Anchor Watch's own plugins are signed with (`aw_plugin::sign`), and its
/// releases (`update.rs`).
pub(crate) const OWN_KEY: &str = "5b01de15d4aa06dfd194d0beea9f85e252447940f366a8b6d248652137c5af5e5b429fae8a0012f9ae8382e58fdc762f7652bd9d7cbe25f2a5490aa50aeb3251";

/// Why an installed plugin signed by `signer` is not taken, given the key remembered for
/// its id; None if it is. A plugin must be signed, and by the key its id was first seen
/// with: a copy someone changed on its way here, or another plugin under a known id, is
/// refused.
fn not_the_authors(signer: Option<&str>, remembered: Option<&str>) -> Option<String> {
    match (signer, remembered) {
        (None, _) => Some("it is not signed, so nothing says who made it or that it is as they made it (an unsigned plugin loads in developer mode only)".into()),
        (Some(now), Some(before)) if now != before => Some(format!(
            "it is signed by another key ({}) than the plugin with this id you had ({}). If its author did change keys, delete the plugin and add it again",
            aw_plugin::sign::short(now),
            aw_plugin::sign::short(before)
        )),
        _ => None,
    }
}

/// What a plugin's check said, for the plugin as it was then.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct CheckRecord {
    fingerprint: String,
    passed: bool,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    needs: Vec<Need>,
    /// The parts it said cannot work; empty: the parts the missing dependencies are for.
    #[serde(default)]
    parts: Vec<String>,
}

/// A plugin's own settings the user set, by key.
type OwnSettings = BTreeMap<String, f32>;
/// What each part starts with where it is used, by part id, then key.
type PartDefaults = BTreeMap<String, BTreeMap<String, f32>>;
/// The rows of a plugin's lists (`[[plugin.list]]`), by the list's key.
type Lists = BTreeMap<String, Vec<aw_plugin::list::Row>>;

/// Goes up whenever anything about the plugins changes (one turned on or off, a setting,
/// a list): what runs plugins' parts looks again when it has.
static VERSION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn version() -> u64 {
    VERSION.load(std::sync::atomic::Ordering::Relaxed)
}

#[derive(Default)]
struct Registry {
    /// Where installed plugins are.
    dir: Option<PathBuf>,
    /// Where their programs are unpacked to run.
    cache: Option<PathBuf>,
    plugins: Vec<Plugin>,
    refused: Vec<Refused>,
    /// Where the plugins in developer mode are, as the user added them: each an `.awp`
    /// or a folder of a plugin's files.
    dev: Vec<PathBuf>,
    on: Vec<String>,
    settings: HashMap<String, OwnSettings>,
    part_defaults: HashMap<String, PartDefaults>,
    lists: HashMap<String, Lists>,
    /// The texts the user set for parts (`[[source.text]]`), by plugin, part and key.
    texts: HashMap<String, BTreeMap<String, BTreeMap<String, String>>>,
    checks: HashMap<String, CheckRecord>,
    /// The key each installed plugin's id belongs to (`AUTHORS`).
    authors: HashMap<String, String>,
    /// What was handed to the canvas, by part, until something changes.
    shaders: HashMap<String, PluginPart>,
    /// Each plugin's helper, while it runs (by plugin id).
    helpers: HashMap<String, HelperSlot>,
    /// How many times each plugin's helper was started: part of a helper part's version,
    /// so the canvas opens its sessions afresh on a new run.
    starts: HashMap<String, u32>,
    /// What last went wrong with a part while it ran, by `<plugin>/<part>`.
    problems: HashMap<String, String>,
}

/// A plugin's helper process.
enum HelperSlot {
    /// Being started, on a thread of its own.
    Starting,
    Running(Arc<Helper>, u32),
    /// It would not start, or stopped: not started again until the plugin is turned
    /// off and on. Why is in problems.
    Failed,
}

/// How long a helper runs on with no sessions before it is stopped.
const HELPER_IDLE: std::time::Duration = std::time::Duration::from_secs(5);

static REGISTRY: Mutex<Option<Registry>> = Mutex::new(None);

fn with<T>(f: impl FnOnce(&mut Registry) -> T) -> T {
    let mut guard = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
    f(guard.get_or_insert_with(Registry::default))
}

/// Finds the plugins and reads what is kept for them. Called once at start.
pub fn init(settings: &Settings) {
    let base = match crate::dev_var("AW_DATA_DIR") {
        Some(dir) => Some(PathBuf::from(dir)),
        None => crate::folders::data().ok(),
    };
    let cache = match crate::dev_var("AW_DATA_DIR") {
        Some(dir) => Some(PathBuf::from(dir).join("plugin-programs")),
        None => crate::folders::local().ok().map(|l| l.join("plugins")),
    };
    with(|r| {
        r.dir = base.map(|b| b.join("plugins"));
        r.cache = cache;
        r.on = settings.get(ON).unwrap_or_default();
        r.settings = settings.get(SETTINGS).unwrap_or_default();
        r.part_defaults = settings.get(PARTS).unwrap_or_default();
        r.lists = settings.get(LISTS).unwrap_or_default();
        r.texts = settings.get(TEXTS).unwrap_or_default();
        r.checks = settings.get(CHECKS).unwrap_or_default();
        r.authors = settings.get(AUTHORS).unwrap_or_default();
        r.dev = settings.get::<Vec<String>>(DEV).unwrap_or_default().into_iter().map(PathBuf::from).collect();
        r.scan();
    });
    // Plugins' audio filters on the Studio's sources (role studio.audio-filter).
    aw_mixer::plugin::set_loader(audio_part);
}

impl Registry {
    fn scan(&mut self) {
        self.plugins.clear();
        self.refused.clear();
        self.shaders.clear();
        self.helpers.clear();
        self.problems.clear();
        let mut found: Vec<Result<Plugin, Refused>> = Vec::new();
        if let Some(dir) = &self.dir
            && let Ok(entries) = std::fs::read_dir(dir)
        {
            let mut files: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("awp")))
                .collect();
            files.sort();
            found.extend(files.iter().map(|f| Plugin::open(f)));
        }
        // Plugins being written, after the installed ones: one with the same id wins.
        for folder in crate::dev_var_str("AW_PLUGIN_DEV").iter().flat_map(|v| v.split(';')).filter(|f| !f.trim().is_empty()) {
            found.push(Plugin::open(Path::new(folder.trim())));
        }
        found.extend(self.dev.iter().map(|at| open_dev(at)));
        for result in found {
            // An installed plugin is signed, by the key its id belongs to. One in
            // developer mode is its author's own work in progress: not asked.
            let result = result.and_then(|plugin| {
                if plugin.kind == Kind::Folder || self.dev.contains(&plugin.path) {
                    return Ok(plugin);
                }
                match not_the_authors(plugin.signer.as_deref(), self.authors.get(plugin.id()).map(String::as_str)) {
                    Some(reason) => Err(Refused {
                        path: plugin.path.clone(),
                        id: Some(plugin.id().to_string()),
                        name: Some(plugin.manifest.plugin.name.clone()),
                        reason,
                    }),
                    None => {
                        if let Some(signer) = &plugin.signer {
                            self.authors.entry(plugin.id().to_string()).or_insert_with(|| signer.clone());
                        }
                        Ok(plugin)
                    }
                }
            });
            match result {
                Ok(plugin) => {
                    if let Some(at) = self.plugins.iter().position(|p| p.id() == plugin.id()) {
                        if plugin.kind == Kind::Folder || self.dev.contains(&plugin.path) {
                            self.plugins[at] = plugin;
                        } else {
                            self.refused.push(Refused {
                                path: plugin.path.clone(),
                                id: Some(plugin.id().to_string()),
                                name: Some(plugin.manifest.plugin.name.clone()),
                                reason: "another installed plugin has the same id".into(),
                            });
                        }
                    } else {
                        self.plugins.push(plugin);
                    }
                }
                Err(refused) => {
                    eprintln!("plugins: {} was not loaded: {}", refused.path.display(), refused.reason);
                    self.refused.push(refused);
                }
            }
        }
        for p in &self.plugins {
            println!("plugins: {} {} ({})", p.id(), p.manifest.plugin.version, p.path.display());
        }
    }

    fn plugin(&self, id: &str) -> Option<&Plugin> {
        self.plugins.iter().find(|p| p.id() == id)
    }

    /// Whether `p` is in developer mode: read from where it is made (a file or folder
    /// the user added, or a folder `AW_PLUGIN_DEV` names), not installed.
    fn in_dev(&self, p: &Plugin) -> bool {
        p.kind == Kind::Folder || self.dev.contains(&p.path)
    }

    /// Reads the plugin in `folder` again. One that is loaded and still has its id is
    /// replaced where it is, and only what ran of it starts afresh; anything else (it
    /// could not be read before or cannot now, or its id changed) is a new look at
    /// every plugin.
    fn reload(&mut self, folder: &Path) {
        let at = self.plugins.iter().position(|p| self.in_dev(p) && p.path == folder);
        match (at, open_dev(folder)) {
            (Some(at), Ok(plugin)) if plugin.id() == self.plugins[at].id() => {
                let id = plugin.id().to_string();
                println!("plugins: reloaded {id} {} ({})", plugin.manifest.plugin.version, folder.display());
                self.plugins[at] = plugin;
                self.helpers.remove(&id);
                self.problems.retain(|k, _| !k.starts_with(&format!("{id}/")));
                self.shaders.clear();
            }
            _ => self.scan(),
        }
    }

    /// Everything kept for plugin `id` goes: it was deleted, or taken out of developer mode.
    fn forget(&mut self, id: &str) {
        if let Some(cache) = &self.cache {
            let _ = std::fs::remove_dir_all(cache.join(id));
        }
        self.on.retain(|x| x != id);
        self.settings.remove(id);
        self.part_defaults.remove(id);
        self.checks.remove(id);
        self.authors.remove(id);
        self.lists.remove(id);
        self.texts.remove(id);
        // A game's kept files (`game-files/<plugin>`) stay: they are the user's saved games,
        // and are there again when the plugin is added again.
    }

    /// What the check says now, for the plugin as it is now.
    fn status(&self, p: &Plugin) -> Status {
        let m = &p.manifest;
        let here = platform();
        let deps = m.dependencies_on(here);
        let parts: Vec<String> = m.parts_on(here).iter().map(|x| x.id.to_string()).collect();
        let mut status = Status::default();
        if deps.is_empty() {
            status.check = "none";
            return status;
        }
        let Some(record) = self.checks.get(p.id()).filter(|r| r.fingerprint == p.fingerprint) else {
            status.check = "unchecked";
            status.blocked = Some("Its dependencies have not been checked yet.".into());
            return status;
        };
        if record.passed {
            status.check = "passed";
            return status;
        }
        status.check = "failed";
        status.reason = record.reason.clone();
        let mut seen = HashSet::new();
        for need in &record.needs {
            let Some(dep) = deps.iter().find(|d| d.id == need.dependency) else {
                continue;
            };
            if seen.insert(dep.id.clone()) {
                status.missing.push(Missing::of(dep, need.download.as_deref()));
            }
        }
        // The parts that cannot work: those the check named, else those the missing
        // dependencies are for, else (it named nothing) those any dependency is for.
        let named: Vec<&aw_plugin::Dependency> = deps.iter().copied().filter(|d| seen.contains(&d.id)).collect();
        let scope = if named.is_empty() { deps.clone() } else { named };
        let covered: HashSet<String> = if !record.parts.is_empty() {
            record.parts.iter().cloned().collect()
        } else if scope.iter().any(|d| d.parts.is_none()) {
            parts.iter().cloned().collect()
        } else {
            scope.iter().flat_map(|d| d.parts.iter().flatten().cloned()).collect()
        };
        let why = record.reason.clone().unwrap_or_else(|| "Missing dependencies".into());
        if parts.iter().all(|x| covered.contains(x)) {
            status.blocked = Some(why);
        } else {
            for part in parts.iter().filter(|x| covered.contains(*x)) {
                status.unavailable.insert(part.clone(), why.clone());
            }
        }
        status
    }

    fn active(&self, p: &Plugin) -> bool {
        self.on.iter().any(|x| x == p.id()) && self.status(p).blocked.is_none()
    }

    /// Every one of plugin `p`'s own settings: what the user set, else its default.
    fn own(&self, p: &Plugin) -> OwnSettings {
        let kept = self.settings.get(p.id());
        p.manifest
            .plugin
            .setting
            .iter()
            .map(|s| (s.key.clone(), kept.and_then(|k| k.get(&s.key)).map_or(s.default, |v| s.fit(*v))))
            .collect()
    }

    /// Every one of plugin `p`'s lists, each with the rows the user made (none yet: none).
    fn rows(&self, p: &Plugin) -> Lists {
        let kept = self.lists.get(p.id());
        p.manifest
            .plugin
            .list
            .iter()
            .map(|l| {
                let rows: Vec<serde_json::Value> =
                    kept.and_then(|k| k.get(&l.key)).map(|rows| rows.iter().cloned().map(serde_json::Value::Object).collect()).unwrap_or_default();
                (l.key.clone(), l.fit(&rows))
            })
            .collect()
    }

    /// Every text of one of plugin `p`'s source parts: what the user set, else what it
    /// starts as.
    fn texts_of(&self, p: &Plugin, source: &aw_plugin::manifest::SourcePart) -> BTreeMap<String, String> {
        let kept = self.texts.get(p.id()).and_then(|parts| parts.get(&source.id));
        source
            .text
            .iter()
            .map(|t| (t.key.clone(), kept.and_then(|k| k.get(&t.key)).map_or_else(|| t.default.clone(), |v| t.fit(v))))
            .collect()
    }

    /// What the user set plugin `id`'s part to start with where it is used.
    fn part_defaults(&self, id: &str, part: &str) -> Option<&BTreeMap<String, f32>> {
        self.part_defaults.get(id)?.get(part)
    }

    fn view(&self, p: &Plugin, checking: bool) -> PluginView {
        let m = &p.manifest;
        let status = self.status(p);
        let fitted = |list: &[Setting], kept: Option<&BTreeMap<String, f32>>| -> BTreeMap<String, f32> {
            list.iter()
                .map(|s| (s.key.clone(), kept.and_then(|k| k.get(&s.key)).map_or(s.default, |v| s.fit(*v))))
                .collect()
        };
        let parts = m
            .parts_on(platform())
            .iter()
            .map(|part| {
                let effect = m.effect.iter().find(|e| e.id == part.id);
                // What this app can run: shader effects, helper effects on Windows
                // (pictures are lent to helpers through Direct3D), and suppressors.
                // Widgets are drawn by the page; a share needs a program's sound captured,
                // which this app does on Windows.
                let runs = match effect {
                    Some(e) => e.shader.is_some() || (e.helper.is_some() && cfg!(windows)),
                    // A controller maker is a program the app starts and talks to, which it does on Windows;
                    // an encoder is one too, lent pictures as a helper is.
                    // An automation's module runs in the back end, the same everywhere.
                    // A source's helper is lent pictures as a helper effect's is: on Windows.
                    // A game is a page the app shows in a frame, the same everywhere.
                    None => matches!(part.kind, "suppressor" | "widget" | "automation" | "game") || (matches!(part.kind, "share" | "controller" | "encoder" | "decoder" | "source") && cfg!(windows)),
                };
                let source = m.source.iter().find(|s| s.id == part.id);
                let share = m.share.iter().find(|s| s.id == part.id).map(|s| ShareView {
                    program: s.program.clone(),
                    widget: s.widget.clone(),
                    link: m.permissions.local_app.is_some(),
                    grants: s.grant.clone(),
                    packets: s.packet.clone(),
                });
                PartView {
                    id: part.id.to_string(),
                    name: part.name.to_string(),
                    about: part.about.map(str::to_string),
                    kind: part.kind,
                    runs,
                    roles: part.roles.to_vec(),
                    settings: part.settings.to_vec(),
                    values: fitted(part.settings, self.part_defaults(p.id(), part.id)),
                    unavailable: status.unavailable.get(part.id).cloned(),
                    problem: self.problems.get(&format!("{}/{}", p.id(), part.id)).cloned(),
                    texts: source.map(|s| s.text.clone()).unwrap_or_default(),
                    text_values: source.map(|s| self.texts_of(p, s)).unwrap_or_default(),
                    size: source.and_then(|s| s.size),
                    share,
                    game: m.game.iter().find(|g| g.id == part.id).map(|g| GameView {
                        page: g.page.clone(),
                        glyph: p.game_glyph(&g.id).ok().flatten(),
                        most: g.most(),
                    }),
                }
            })
            .collect();
        PluginView {
            id: p.id().to_string(),
            name: m.plugin.name.clone(),
            version: m.plugin.version.clone(),
            fingerprint: p.fingerprint.clone(),
            author: m.plugin.author.clone(),
            signed: match p.signer.as_deref() {
                Some(OWN_KEY) => "Signed by Anchor Watch".into(),
                Some(key) => format!("Signed with key {}", aw_plugin::sign::short(key)),
                None => "Not signed".into(),
            },
            description: m.plugin.description.clone(),
            credits: m
                .plugin
                .credit
                .iter()
                .map(|c| CreditView { name: c.name.trim().to_string(), url: c.url.clone(), host: host(&c.url) })
                .collect(),
            dev: self.in_dev(p),
            folder: self.in_dev(p).then(|| p.path.to_string_lossy().into_owned()),
            removable: p.kind != Kind::Folder || self.dev.contains(&p.path),
            wanted: self.on.iter().any(|x| x == p.id()),
            on: self.active(p),
            settings: m.plugin.setting.clone(),
            values: self.own(p),
            lists: m.plugin.list.clone(),
            rows: self.rows(p),
            permissions: m.permissions.in_words(),
            parts,
            check: if checking { "checking" } else { status.check },
            reason: status.reason,
            missing: status.missing,
            blocked: status.blocked,
            native: m.permissions.native_code,
        }
    }

    fn list(&self, checking: &HashSet<String>) -> PluginList {
        PluginList {
            plugins: self.plugins.iter().map(|p| self.view(p, checking.contains(p.id()))).collect(),
            refused: self
                .refused
                .iter()
                .map(|r| RefusedView {
                    file: r.path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default(),
                    name: r.name.clone().or_else(|| r.id.clone()),
                    reason: r.reason.clone(),
                    deletable: self.installed_file(&r.path),
                    folder: self.dev.contains(&r.path).then(|| r.path.to_string_lossy().into_owned()),
                })
                .collect(),
        }
    }

    /// Whether `path` is an `.awp` in the installed plugins' folder (not a folder being
    /// written, which is not the app's to delete).
    fn installed_file(&self, path: &Path) -> bool {
        self.dir.as_deref().is_some_and(|dir| path.parent() == Some(dir))
            && path.extension().is_some_and(|x| x.eq_ignore_ascii_case("awp"))
            && path.is_file()
    }

    /// The plugins whose check is to run: they have dependencies here and have not
    /// passed as they are now. A check is a program of the plugin's, so none runs for a
    /// plugin the user has not turned on: adding a plugin runs nothing. One that was
    /// turned on and failed is checked again (it was turned off for failing), so putting
    /// in what was missing clears it.
    fn due(&self) -> Vec<Plugin> {
        self.plugins
            .iter()
            .filter(|p| !p.manifest.dependencies_on(platform()).is_empty())
            .filter(|p| {
                let record = self.checks.get(p.id()).filter(|r| r.fingerprint == p.fingerprint);
                !record.is_some_and(|r| r.passed) && (record.is_some() || self.on.iter().any(|x| x == p.id()))
            })
            .cloned()
            .collect()
    }

    fn save(&self, settings: &Settings) {
        // Whatever changed, running audio filters ask again whether their plugin is on.
        aw_mixer::plugin::plugins_changed();
        settings.set(ON, &self.on);
        settings.set(SETTINGS, &self.settings);
        settings.set(PARTS, &self.part_defaults);
        settings.set(LISTS, &self.lists);
        settings.set(TEXTS, &self.texts);
        settings.set(CHECKS, &self.checks);
        settings.set(AUTHORS, &self.authors);
        settings.set(DEV, &self.dev.iter().map(|d| d.to_string_lossy().into_owned()).collect::<Vec<_>>());
        VERSION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
}

/// A plugin in developer mode, read from where it is: an `.awp`, or the folder of its
/// files. One that is gone says so, rather than being taken for a damaged plugin.
fn open_dev(folder: &Path) -> Result<Plugin, Refused> {
    if folder.is_file() {
        if folder.extension().is_some_and(|x| x.eq_ignore_ascii_case("awp")) {
            return Plugin::open(folder);
        }
        return Err(Refused {
            path: folder.to_path_buf(),
            id: None,
            name: None,
            reason: "it is not an .awp file".into(),
        });
    }
    if !folder.is_dir() {
        return Err(Refused {
            path: folder.to_path_buf(),
            id: None,
            name: None,
            reason: "it is not there any more".into(),
        });
    }
    // Asked before anything in it is read: a folder chosen by mistake may be a whole disk.
    if !folder.join("plugin.toml").is_file() {
        return Err(Refused {
            path: folder.to_path_buf(),
            id: None,
            name: None,
            reason: "there is no plugin.toml in it (choose the folder that holds the plugin's files)".into(),
        });
    }
    Plugin::open(folder)
}

#[derive(Default)]
struct Status {
    check: &'static str,
    reason: Option<String>,
    missing: Vec<Missing>,
    blocked: Option<String>,
    unavailable: HashMap<String, String>,
}

/// A missing dependency as the plugin's window shows it, with the one button the plugin
/// chose: the download its check picked for this PC, else the dependency's page.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Missing {
    id: String,
    name: String,
    note: Option<String>,
    kind: DependencyKind,
    /// "download" (a direct link to an installer) or "page".
    link: Option<&'static str>,
    /// For a download, its label.
    download: Option<String>,
    /// Where the link leads, as its host (`download.example.com`).
    host: Option<String>,
}

impl Missing {
    fn of(dep: &aw_plugin::Dependency, download: Option<&str>) -> Missing {
        let chosen = download.and_then(|label| dep.download.iter().find(|d| d.label == label));
        let (link, url) = match (chosen, &dep.page) {
            (Some(d), _) => (Some("download"), Some(d.url.as_str())),
            (None, Some(page)) => (Some("page"), Some(page.as_str())),
            // One installer for everyone, and no page: that is the download.
            (None, None) if dep.download.len() == 1 => (Some("download"), Some(dep.download[0].url.as_str())),
            (None, None) => (None, None),
        };
        Missing {
            id: dep.id.clone(),
            name: dep.name.clone(),
            note: dep.note.clone(),
            kind: dep.kind,
            link,
            download: match link {
                Some("download") => chosen.map(|d| d.label.clone()).or_else(|| dep.download.first().map(|d| d.label.clone())),
                _ => None,
            },
            host: url.and_then(host),
        }
    }
}

fn host(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://")?;
    Some(rest.split(['/', '?', '#']).next()?.to_string())
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PartView {
    id: String,
    name: String,
    about: Option<String>,
    kind: &'static str,
    /// The app can run this kind of part here.
    runs: bool,
    /// Where the app uses it.
    roles: Vec<aw_plugin::manifest::Role>,
    settings: Vec<Setting>,
    /// What a new one starts with.
    values: BTreeMap<String, f32>,
    /// Why it cannot be used here, when a dependency it needs is missing.
    unavailable: Option<String>,
    /// What last went wrong while it ran (a helper that stopped, a session it refused).
    problem: Option<String>,
    /// For a source: the texts it declares, and what each is set to.
    texts: Vec<aw_plugin::manifest::Text>,
    text_values: BTreeMap<String, String>,
    /// For a source: the size it starts at on the canvas (None: the canvas's own).
    size: Option<[u32; 2]>,
    /// For a share: whose sound it shares, the widget it fills, and its grants and packets.
    share: Option<ShareView>,
    /// For a game: its page, its glyph and how many people it takes.
    game: Option<GameView>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GameView {
    /// The page, as a path in the plugin (`games/...`): the frame's address ends with it.
    page: String,
    /// Its glyph, made safe: SVG text the page colors.
    glyph: Option<String>,
    most: u32,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareView {
    program: String,
    widget: Option<String>,
    /// Its plugin links it to a program on this PC (`local_app`).
    link: bool,
    grants: Vec<aw_plugin::manifest::Grant>,
    packets: Vec<aw_plugin::manifest::Packet>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginView {
    id: String,
    name: String,
    version: String,
    /// Changes when its files do: what the page keeps of it (a compiled module) is made again.
    fingerprint: String,
    author: String,
    /// Who signed it, in words: Anchor Watch, a key as people compare it, or nobody (in
    /// developer mode only).
    signed: String,
    description: String,
    /// Who and what it credits, in its order: shown under the description.
    credits: Vec<CreditView>,
    /// In developer mode: loaded from the folder it is written in, not installed.
    dev: bool,
    /// That folder, which its reload reads again.
    folder: Option<String>,
    /// It can be deleted (an installed file) or taken out of developer mode (a folder
    /// the user added; one `AW_PLUGIN_DEV` names is not the app's to drop).
    removable: bool,
    /// The user turned it on.
    wanted: bool,
    /// It is on and working.
    on: bool,
    /// The plugin-wide variables, and their values.
    settings: Vec<Setting>,
    values: BTreeMap<String, f32>,
    /// The lists it declares, and each one's rows.
    lists: Vec<aw_plugin::list::List>,
    rows: Lists,
    /// What it is allowed, in words.
    permissions: Vec<&'static str>,
    parts: Vec<PartView>,
    /// "none" (nothing to check), "unchecked", "checking", "passed" or "failed".
    check: &'static str,
    /// What the check said, when it did not pass.
    reason: Option<String>,
    missing: Vec<Missing>,
    /// Why it cannot be turned on.
    blocked: Option<String>,
    /// It runs programs of its own.
    native: bool,
}

/// One credit as the page shows it: a name, linked to where its host says.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreditView {
    name: String,
    url: String,
    host: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RefusedView {
    file: String,
    name: Option<String>,
    reason: String,
    /// It is an installed `.awp`, so Delete can remove it.
    deletable: bool,
    /// The folder of a plugin in developer mode: it can be read again, or taken out.
    folder: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginList {
    plugins: Vec<PluginView>,
    refused: Vec<RefusedView>,
}

/// The graphics card the Studio draws on, as a check is told it: Windows' first.
fn adapter() -> String {
    aw_capture::gpu::adapters()
        .ok()
        .and_then(|cards| cards.into_iter().find(|c| c.default))
        .map(|c| format!("0x{}", aw_capture::gpu::luid_hex(c.luid)))
        .unwrap_or_else(|| "0x0000000000000000".into())
}

fn run_check(p: &Plugin, cache: Option<&Path>, adapter: &str, own: &OwnSettings) -> CheckRecord {
    let failed = |reason: String| CheckRecord {
        fingerprint: p.fingerprint.clone(),
        passed: false,
        reason: Some(reason),
        needs: Vec::new(),
        parts: Vec::new(),
    };
    let Some(path) = p.manifest.check.get(platform()) else {
        return failed("It has no check for this system.".into());
    };
    let Some(cache) = cache else {
        return failed("There is no folder to run its check from.".into());
    };
    let program = match p.program(cache, path) {
        Ok(program) => program,
        Err(e) => return failed(format!("Its check could not be unpacked: {e:#}")),
    };
    let folder = program.parent().map(Path::to_path_buf).unwrap_or_else(|| cache.to_path_buf());
    let id = p.id().to_string();
    let answer = check::run(&program, &folder, adapter, own, move |line| println!("plugin {id}: {line}"));
    println!("plugins: {} checked: {answer:?}", p.id());
    match answer {
        Ok(Answer::Ready { .. }) => CheckRecord {
            fingerprint: p.fingerprint.clone(),
            passed: true,
            reason: None,
            needs: Vec::new(),
            parts: Vec::new(),
        },
        Ok(Answer::Unavailable { reason, parts, needs }) => {
            let declared: Vec<Need> = needs
                .into_iter()
                .filter(|n| {
                    let known = p.manifest.dependency.iter().any(|d| d.id == n.dependency);
                    if !known {
                        eprintln!("plugins: {} named a dependency it does not declare: {}", p.id(), n.dependency);
                    }
                    known
                })
                .collect();
            CheckRecord {
                fingerprint: p.fingerprint.clone(),
                passed: false,
                reason: Some(reason),
                needs: declared,
                parts,
            }
        }
        Err(e) => failed(format!("Its check did not work: {e:#}")),
    }
}

/// A plugin effect for the canvas: its shader, or a link to its helper (started on a
/// thread of its own the first time it is asked for, so drawing never waits). None
/// unless its plugin is on and working and the part can be used here.
pub fn part(part: &str) -> Option<PluginPart> {
    with(|r| {
        if let Some(made) = r.shaders.get(part) {
            return Some(made.clone());
        }
        let (id, part_id) = part.split_once('/')?;
        let p = r.plugin(id)?;
        if !r.active(p) || r.status(p).unavailable.contains_key(part_id) {
            return None;
        }
        // An effect, or a source: a picture of the plugin's own, drawn by its helper as
        // the first effect of the layer it is.
        let effect = p.manifest.effect.iter().find(|e| e.id == part_id);
        let source = p.manifest.source.iter().find(|s| s.id == part_id);
        let declared: &[Setting] = match (effect, source) {
            (Some(e), _) => &e.setting,
            (None, Some(s)) => &s.setting,
            (None, None) => return None,
        };
        let kept = r.part_defaults(id, part_id).cloned();
        let kept = kept.as_ref();
        let range = Setting::range;
        let settings: Vec<PluginValue> = declared
            .iter()
            .map(|s| {
                let (min, max) = range(s);
                PluginValue {
                    key: s.key.clone(),
                    default: kept.and_then(|k| k.get(&s.key)).map_or(s.default, |v| s.fit(*v)),
                    min,
                    max,
                }
            })
            .collect();
        // The plugin's own settings, in their order, for a shader's `plugin.v0` and `v1`.
        let own = r.own(p);
        let own: Vec<f32> = p.manifest.plugin.setting.iter().map(|s| own[&s.key]).collect();
        let made = if source.is_some() || effect.is_some_and(|e| e.helper.is_some()) {
            let (helper, start) = match r.helpers.get(id) {
                Some(HelperSlot::Running(h, start)) => (h.clone(), *start),
                Some(_) => return None,
                None => {
                    let p = p.clone();
                    start_helper(r, p);
                    return None;
                }
            };
            if !helper.parts.iter().any(|x| x == part_id) {
                r.problems.insert(part.to_string(), "Its helper cannot run it on this PC.".into());
                return None;
            }
            PluginPart::Helper(Arc::new(PluginHelper {
                version: format!("{}/{start}", p.fingerprint),
                link: Arc::new(PartLink {
                    helper: Arc::downgrade(&helper),
                    part: part.to_string(),
                }),
                settings,
                // A source draws with the system's own drawing, which multiplies colors
                // by their alpha; a filter hands back what it was given.
                premultiplied: source.is_some(),
            }))
        } else {
            let effect = effect?;
            let source = String::from_utf8(p.read(effect.shader.as_deref()?).ok()?).ok()?;
            PluginPart::Shader(Arc::new(PluginShader {
                version: p.fingerprint.clone(),
                source,
                passes: effect.passes.clone().unwrap_or_default(),
                history: effect.history.unwrap_or(false),
                settings,
                plugin: own,
            }))
        };
        r.shaders.insert(part.to_string(), made.clone());
        Some(made)
    })
}

/// Starts plugin `p`'s helper on a thread of its own; meanwhile its parts do nothing.
fn start_helper(r: &mut Registry, p: Plugin) {
    let id = p.id().to_string();
    let start = {
        let n = r.starts.entry(id.clone()).or_default();
        *n += 1;
        *n
    };
    r.helpers.insert(id.clone(), HelperSlot::Starting);
    let cache = r.cache.clone();
    let own = r.own(&p);
    std::thread::spawn(move || {
        let started = (|| -> anyhow::Result<Helper> {
            let path = p
                .manifest
                .effect
                .iter()
                .find_map(|e| e.helper.as_ref()?.get(platform()))
                .or_else(|| p.manifest.source.iter().find_map(|s| s.helper.get(platform())))
                .ok_or_else(|| anyhow::anyhow!("it has no helper for this system"))?;
            let cache = cache.ok_or_else(|| anyhow::anyhow!("there is no folder to run it from"))?;
            let program = p.program(&cache, path)?;
            let folder = program.parent().map(Path::to_path_buf).unwrap_or(cache);
            let log_id = id.clone();
            Helper::start(&program, &folder, &adapter(), &own, move |line| println!("plugin {log_id}: {line}"))
        })();
        let helper = with(|r| {
            // Turned off (or reloaded) while it started: let it go.
            if !matches!(r.helpers.get(&id), Some(HelperSlot::Starting)) || r.starts.get(&id) != Some(&start) {
                return None;
            }
            r.shaders.retain(|k, _| !k.starts_with(&format!("{id}/")));
            match started {
                Ok(h) => {
                    println!("plugins: {id}'s helper started; it can run {:?}", h.parts);
                    let h = Arc::new(h);
                    // What it is to know from the start: its parts' texts and, if it is
                    // told the stream's events, the totals as they stand.
                    for s in &p.manifest.source {
                        if !s.text.is_empty() {
                            let _ = h.send(&ToHelper::Texts { part: s.id.clone(), texts: r.texts_of(&p, s) });
                        }
                    }
                    if p.manifest.permissions.stream_events
                        && let Some(totals) = TOTALS.lock().unwrap_or_else(|e| e.into_inner()).clone()
                    {
                        let _ = h.send(&ToHelper::Totals { totals });
                    }
                    r.helpers.insert(id.clone(), HelperSlot::Running(h.clone(), start));
                    Some(h)
                }
                Err(e) => {
                    let why = format!("Its helper would not start: {e:#}");
                    eprintln!("plugins: {id}: {why}");
                    for part in helper_parts(&p) {
                        r.problems.insert(format!("{id}/{part}"), why.clone());
                    }
                    r.helpers.insert(id.clone(), HelperSlot::Failed);
                    None
                }
            }
        });
        // Watched while it runs: stopped once nothing has used it for a while, and kept
        // off if it stops by itself.
        let Some(helper) = helper else {
            return;
        };
        let weak = Arc::downgrade(&helper);
        drop(helper);
        let mut idle = std::time::Duration::ZERO;
        let step = std::time::Duration::from_secs(1);
        loop {
            std::thread::sleep(step);
            let Some(h) = weak.upgrade() else {
                return;
            };
            let gone = !h.running();
            idle = if h.sessions() == 0 { idle + step } else { std::time::Duration::ZERO };
            if !gone && idle < HELPER_IDLE {
                continue;
            }
            with(|r| {
                let ours = matches!(r.helpers.get(&id), Some(HelperSlot::Running(x, _)) if Arc::ptr_eq(x, &h));
                if !ours {
                    return;
                }
                r.shaders.retain(|k, _| !k.starts_with(&format!("{id}/")));
                if gone {
                    let why = "Its helper stopped.".to_string();
                    eprintln!("plugins: {id}: {why}");
                    for part in helper_parts(&p) {
                        r.problems.insert(format!("{id}/{part}"), why.clone());
                    }
                    r.helpers.insert(id.clone(), HelperSlot::Failed);
                } else {
                    println!("plugins: {id}'s helper is not used any more; it is stopped");
                    r.helpers.remove(&id);
                }
            });
            return;
        }
    });
}

fn helper_parts(p: &Plugin) -> Vec<String> {
    let effects = p.manifest.effect.iter().filter(|e| e.helper.is_some()).map(|e| e.id.clone());
    effects.chain(p.manifest.source.iter().map(|s| s.id.clone())).collect()
}

/// The totals last handed to helpers, for one that starts later.
static TOTALS: Mutex<Option<serde_json::Value>> = Mutex::new(None);

/// Sends `message` to the helper of every plugin that is told the stream's events
/// (`stream_events`) and has one running.
fn to_listening_helpers(message: &ToHelper) {
    let helpers: Vec<Arc<Helper>> = with(|r| {
        r.plugins
            .iter()
            .filter(|p| p.manifest.permissions.stream_events)
            .filter_map(|p| match r.helpers.get(p.id()) {
                Some(HelperSlot::Running(h, _)) => Some(h.clone()),
                _ => None,
            })
            .collect()
    });
    for h in helpers {
        let _ = h.send(message);
    }
}

/// Something happened on the stream: helpers that are told are told.
pub fn feed_event(event: serde_json::Value) {
    to_listening_helpers(&ToHelper::Event { event });
}

/// The stream's totals changed.
pub fn feed_totals(totals: serde_json::Value) {
    *TOTALS.lock().unwrap_or_else(|e| e.into_inner()) = Some(totals.clone());
    to_listening_helpers(&ToHelper::Totals { totals });
}

/// A picture an event named is on this PC now.
pub fn feed_resource(url: &str, path: &Path) {
    to_listening_helpers(&ToHelper::Resource { url: url.to_string(), path: path.to_string_lossy().into_owned() });
}

/// Whether any helper is being told the stream's events now (so pictures are worth
/// fetching for it).
pub fn helpers_listening() -> bool {
    with(|r| {
        r.plugins.iter().any(|p| p.manifest.permissions.stream_events && matches!(r.helpers.get(p.id()), Some(HelperSlot::Running(..))))
    })
}

/// How large a plugin's source part's picture is (None: as large as the canvas), if its
/// plugin is on and the part can be used here.
pub fn source_size(part: &str) -> Option<Option<[u32; 2]>> {
    let (id, part_id) = part.split_once('/')?;
    with(|r| {
        let p = r.plugin(id)?;
        if !r.active(p) || r.status(p).unavailable.contains_key(part_id) {
            return None;
        }
        p.manifest.source.iter().find(|s| s.id == part_id).map(|s| s.size)
    })
}

/// Whether a plugin's source's picture is changing by itself, so that the canvas is to
/// be drawn again though nothing else changed. A helper that is still starting counts:
/// drawing is what gets it started and its first picture shown.
pub fn source_moving(part: &str) -> bool {
    let Some((id, _)) = part.split_once('/') else {
        return false;
    };
    with(|r| match r.helpers.get(id) {
        Some(HelperSlot::Running(h, _)) => h.animating(),
        Some(HelperSlot::Failed) => false,
        Some(HelperSlot::Starting) | None => r.plugin(id).is_some_and(|p| r.active(p)),
    })
}

/// Sets the texts of one of a plugin's source parts (`[[source.text]]`). Its helper,
/// if it runs, is told at once.
#[tauri::command]
pub fn set_part_texts(
    settings: State<'_, Settings>,
    id: String,
    part: String,
    texts: BTreeMap<String, String>,
) -> Result<PluginList, String> {
    with(|r| {
        let p = r.plugin(&id).ok_or("That plugin is not installed.")?.clone();
        let source = p.manifest.source.iter().find(|s| s.id == part).ok_or("That plugin has no such part.")?;
        let fitted: BTreeMap<String, String> = texts
            .into_iter()
            .map(|(key, value)| {
                let t = source.text.iter().find(|t| t.key == key).ok_or_else(|| format!("There is no text {key}."))?;
                Ok((key, t.fit(&value)))
            })
            .collect::<Result<_, String>>()?;
        r.texts.entry(id.clone()).or_default().insert(part.clone(), fitted);
        if let Some(HelperSlot::Running(h, _)) = r.helpers.get(&id) {
            let _ = h.send(&ToHelper::Texts { part, texts: r.texts_of(&p, source) });
        }
        r.save(&settings);
        Ok(r.list(&HashSet::new()))
    })
}

/// One helper part, as the canvas talks to it. It holds its helper weakly: the helper
/// stops when the app lets it go, whatever the canvas still holds.
struct PartLink {
    helper: Weak<Helper>,
    /// `<plugin>/<part>`.
    part: String,
}

impl PartLink {
    fn part_id(&self) -> &str {
        self.part.split_once('/').map_or("", |(_, p)| p)
    }
}

impl HelperLink for PartLink {
    fn open(&self, size: (u32, u32), pictures: [(u64, u64); 3], fence: u64, values: &[f32]) -> Option<u32> {
        let helper = self.helper.upgrade()?;
        match helper.open(self.part_id(), size, pictures, fence, values) {
            Ok(session) => Some(session),
            Err(e) => {
                self.stopped(0, &format!("{e:#}"));
                None
            }
        }
    }

    fn state(&self, session: u32) -> HelperState {
        match self.helper.upgrade().map(|h| h.session(session)) {
            Some(Session::Opening) => HelperState::Opening,
            Some(Session::Open) => HelperState::Open,
            Some(Session::Failed(why)) => HelperState::Failed(why),
            None => HelperState::Failed("Its helper stopped.".into()),
        }
    }

    fn set(&self, session: u32, setting: u32, value: f32) {
        if let Some(h) = self.helper.upgrade() {
            let _ = h.send(&ToHelper::Set { session, setting, value });
        }
    }

    fn frame(&self, session: u32, n: u64, slot: u32) {
        if let Some(h) = self.helper.upgrade() {
            let _ = h.send(&ToHelper::Frame { session, n, slot });
        }
    }

    fn close(&self, session: u32) {
        if let Some(h) = self.helper.upgrade() {
            h.close(session);
        }
    }

    fn stopped(&self, session: u32, reason: &str) {
        if let Some(h) = self.helper.upgrade()
            && session != 0
        {
            h.fail(session, reason);
        }
        with(|r| {
            r.problems.insert(self.part.clone(), reason.to_string());
        });
    }
}

/// The plugins, as they are; no check is run.
#[tauri::command]
pub fn plugins_list() -> PluginList {
    with(|r| r.list(&HashSet::new()))
}

/// Runs the checks that are due (in parallel), then gives the plugins.
#[tauri::command]
pub async fn check_plugins(settings: State<'_, Settings>) -> Result<PluginList, String> {
    let (due, cache) = with(|r| {
        let due: Vec<(Plugin, OwnSettings)> = r.due().into_iter().map(|p| {
            let own = r.own(&p);
            (p, own)
        }).collect();
        (due, r.cache.clone())
    });
    if due.is_empty() {
        return Ok(plugins_list());
    }
    let records = tauri::async_runtime::spawn_blocking(move || {
        let adapter = adapter();
        std::thread::scope(|s| {
            let running: Vec<_> = due
                .iter()
                .map(|(p, own)| {
                    let (cache, adapter) = (cache.as_deref(), adapter.as_str());
                    s.spawn(move || (p.id().to_string(), run_check(p, cache, adapter, own)))
                })
                .collect();
            running.into_iter().filter_map(|t| t.join().ok()).collect::<Vec<_>>()
        })
    })
    .await
    .map_err(|e| e.to_string())?;
    Ok(with(|r| {
        for (id, record) in records {
            r.checks.insert(id.clone(), record);
            // Nothing of it can work here: it goes back to off, and says why.
            if r.plugin(&id).is_some_and(|p| r.status(p).blocked.is_some()) {
                r.on.retain(|x| *x != id);
            }
        }
        r.shaders.clear();
        r.save(&settings);
        r.list(&HashSet::new())
    }))
}

/// Turns a plugin on or off. One that cannot work here cannot be turned on. One that has
/// not been checked yet can: turning it on is what lets its check run (`check_plugins`,
/// which the page asks for next), and it does nothing until that passes.
#[tauri::command]
pub fn set_plugin_on(settings: State<'_, Settings>, id: String, on: bool) -> Result<PluginList, String> {
    with(|r| {
        let p = r.plugin(&id).ok_or("That plugin is not installed.")?;
        let status = r.status(p);
        if on && status.check != "unchecked" && let Some(why) = status.blocked {
            return Err(why);
        }
        r.on.retain(|x| *x != id);
        // Its helper and what went wrong with it start afresh.
        r.helpers.remove(&id);
        r.problems.retain(|k, _| !k.starts_with(&format!("{id}/")));
        if on {
            r.on.push(id);
        }
        r.shaders.clear();
        r.save(&settings);
        Ok(r.list(&HashSet::new()))
    })
}

/// Each of `values` kept within what its setting in `list` allows; a key `list` does not
/// have is refused.
fn fit_all(list: &[Setting], values: BTreeMap<String, f32>) -> Result<BTreeMap<String, f32>, String> {
    values
        .into_iter()
        .map(|(key, value)| {
            let s = list.iter().find(|s| s.key == key).ok_or_else(|| format!("There is no setting {key}."))?;
            Ok((key, s.fit(value)))
        })
        .collect()
}

/// Sets a plugin's own settings (`[[plugin.setting]]`). A helper that runs is told
/// (`configure`), and shaders get them with their next frame.
#[tauri::command]
pub fn set_plugin_settings(
    settings: State<'_, Settings>,
    id: String,
    values: BTreeMap<String, f32>,
) -> Result<PluginList, String> {
    with(|r| {
        let p = r.plugin(&id).ok_or("That plugin is not installed.")?;
        let fitted = fit_all(&p.manifest.plugin.setting, values)?;
        let has = !p.manifest.plugin.setting.is_empty();
        r.settings.insert(id.clone(), fitted);
        let own = r.plugin(&id).map(|p| r.own(p)).unwrap_or_default();
        if has && let Some(HelperSlot::Running(h, _)) = r.helpers.get(&id) {
            let _ = h.send(&ToHelper::Configure { settings: own });
        }
        r.shaders.clear();
        r.save(&settings);
        Ok(r.list(&HashSet::new()))
    })
}

/// Sets the rows of one of a plugin's lists (`[[plugin.list]]`). Each row is made to
/// fit what the list declares; the plugin's automations are configured again with them.
#[tauri::command]
pub fn set_plugin_list(
    settings: State<'_, Settings>,
    id: String,
    list: String,
    rows: Vec<serde_json::Value>,
) -> Result<PluginList, String> {
    with(|r| {
        let p = r.plugin(&id).ok_or("That plugin is not installed.")?;
        let declared = p.manifest.plugin.list.iter().find(|l| l.key == list).ok_or("That plugin has no such list.")?;
        if rows.len() > declared.max {
            return Err(format!("{} takes {} rows at most.", declared.name, declared.max));
        }
        let fitted = declared.fit(&rows);
        r.lists.entry(id).or_default().insert(list, fitted);
        r.save(&settings);
        Ok(r.list(&HashSet::new()))
    })
}

/// What went wrong with a part while it ran, for its plugin's window to show.
pub fn part_problem(part: &str, why: &str) {
    eprintln!("plugins: {part}: {why}");
    // Told once: the notice says which plugin, its window says why.
    let name = with(|r| {
        let new = r.problems.insert(part.to_string(), why.to_string()).is_none();
        let id = part.split('/').next().unwrap_or(part);
        new.then(|| r.plugin(id).map_or_else(|| id.to_string(), |p| p.manifest.plugin.name.clone()))
    });
    if let Some(name) = name {
        crate::notice::fail(format!("The {name} plugin stopped working."));
    }
}

/// A part ran as it should: what went wrong before no longer stands.
pub fn part_fine(part: &str) {
    with(|r| r.problems.remove(part));
}

/// The automation parts (role `studio.automation`) of the plugins that are on and can
/// work here, each with what its module is configured with.
pub fn automations() -> Vec<crate::automation::Spec> {
    with(|r| {
        let mut out = Vec::new();
        for p in r.plugins.iter().filter(|p| r.active(p)) {
            let m = &p.manifest;
            let unavailable = r.status(p).unavailable;
            for a in m.automation.iter().filter(|a| !unavailable.contains_key(&a.id)) {
                if !a.role.iter().any(|role| role.name == "studio.automation") {
                    continue;
                }
                let config = serde_json::json!({ "settings": r.own(p), "lists": r.rows(p) }).to_string();
                let (plugin, module) = (p.clone(), a.module.clone());
                out.push(crate::automation::Spec {
                    key: format!("{}/{}", p.id(), a.id),
                    // A change to the plugin's files, or to anything it is configured
                    // with, starts its module afresh.
                    version: format!("{}:{config}", p.fingerprint),
                    allowed: crate::automation::Allowed {
                        stream_events: m.permissions.stream_events,
                        chat_send: m.permissions.chat_send,
                        studio_control: m.permissions.studio_control,
                    },
                    config,
                    module: Box::new(move || plugin.read(&module)),
                });
            }
        }
        out
    })
}

/// Sets what one of a plugin's parts starts with where it is used (`[[<kind>.setting]]`).
/// Uses that exist (a filter already on a source) keep their own values.
#[tauri::command]
pub fn set_part_defaults(
    settings: State<'_, Settings>,
    id: String,
    part: String,
    values: BTreeMap<String, f32>,
) -> Result<PluginList, String> {
    with(|r| {
        let p = r.plugin(&id).ok_or("That plugin is not installed.")?;
        let list = p
            .manifest
            .parts()
            .into_iter()
            .find(|x| x.id == part.as_str())
            .map(|x| x.settings)
            .ok_or("That plugin has no such part.")?;
        let fitted = fit_all(list, values)?;
        r.part_defaults.entry(id).or_default().insert(part, fitted);
        r.shaders.clear();
        r.save(&settings);
        Ok(r.list(&HashSet::new()))
    })
}

/// An installed plugin that is on, as someone who asks for it is told of it and sent it
/// (`plugin_exchange`): one loaded from a folder while it is being written is not.
pub struct Shared {
    pub file: PathBuf,
    pub name: String,
    pub version: String,
    pub page: Option<String>,
}

pub fn shared(id: &str) -> Option<Shared> {
    with(|r| {
        // Never one in developer mode: an unfinished build is not handed to friends.
        let p = r.plugin(id).filter(|p| r.active(p) && matches!(p.kind, aw_plugin::Kind::Archive) && !r.in_dev(p))?;
        Some(Shared {
            file: p.path.clone(),
            name: p.manifest.plugin.name.clone(),
            version: p.manifest.plugin.version.clone(),
            page: p.manifest.plugin.page.clone(),
        })
    })
}

/// Whether installed plugin `id` runs programs of its own (`native_code`).
pub fn runs_programs(id: &str) -> bool {
    with(|r| r.plugin(id).is_some_and(|p| p.manifest.permissions.native_code))
}

/// Whether an installed plugin is one of Anchor Watch's own, by its signature.
pub fn own(id: &str) -> bool {
    with(|r| r.plugin(id).is_some_and(|p| p.signer.as_deref() == Some(OWN_KEY)))
}

/// Turns an installed plugin on and runs its check. An error is why it cannot work here;
/// it is then installed and off.
pub async fn activate(settings: State<'_, Settings>, id: &str) -> Result<(), String> {
    set_plugin_on(settings.clone(), id.to_string(), true)?;
    check_plugins(settings).await?;
    with(|r| {
        let p = r.plugin(id).ok_or("It is not installed any more.")?;
        match r.status(p).blocked {
            Some(why) => Err(why),
            None if r.active(p) => Ok(()),
            None => Err("It did not turn on.".to_string()),
        }
    })
}

/// Installs an `.awp` (its bytes are the request's body), replacing one with the same id.
#[tauri::command]
pub fn install_plugin(settings: State<'_, Settings>, request: Request<'_>) -> Result<PluginList, String> {
    let InvokeBody::Raw(bytes) = request.body() else {
        return Err("The plugin did not arrive as a file.".into());
    };
    install_bytes(&settings, bytes)?;
    Ok(plugins_list())
}

/// Installs the `.awp` that `bytes` is, replacing one with the same id. Gives its id.
pub fn install_bytes(settings: &Settings, bytes: &[u8]) -> Result<String, String> {
    if bytes.len() as u64 > aw_plugin::archive::MOST {
        return Err("A plugin is at most 64 MB.".into());
    }
    let dir = with(|r| r.dir.clone()).ok_or("There is no folder to keep plugins in.")?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("Could not make {}: {e}", dir.display()))?;
    let trial = dir.join(".new.awp.part");
    std::fs::write(&trial, bytes).map_err(|e| format!("Could not save the plugin: {e}"))?;
    let plugin = match Plugin::open(&trial) {
        Ok(p) => p,
        Err(refused) => {
            let _ = std::fs::remove_file(&trial);
            return Err(format!("That plugin cannot be installed: {}", refused.reason));
        }
    };
    let id = plugin.id().to_string();
    if let Some(reason) = with(|r| not_the_authors(plugin.signer.as_deref(), r.authors.get(&id).map(String::as_str))) {
        let _ = std::fs::remove_file(&trial);
        return Err(format!("That plugin cannot be installed: {reason}."));
    }
    let at = dir.join(format!("{id}.awp"));
    std::fs::rename(&trial, &at).map_err(|e| format!("Could not save the plugin: {e}"))?;
    println!("plugins: installed {id} {}", plugin.manifest.plugin.version);
    with(|r| {
        r.scan();
        r.save(settings);
    });
    Ok(id)
}

/// Windows' Open dialog for a plugin's `.awp`, in front of `owner`. None if cancelled. On
/// a thread of its own: the dialog needs a single-threaded COM apartment.
#[cfg(windows)]
fn plugin_dialog(owner: isize) -> Result<Option<PathBuf>, String> {
    use windows::Win32::Foundation::{ERROR_CANCELLED, HWND};
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize,
    };
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FileOpenDialog, IFileOpenDialog, SIGDN_FILESYSPATH};
    use windows::core::{HRESULT, w};

    std::thread::spawn(move || unsafe {
        let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).is_ok();
        let result = (|| -> windows::core::Result<Option<PathBuf>> {
            let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
            dialog.SetFileTypes(&[COMDLG_FILTERSPEC { pszName: w!("Anchor Watch plugins"), pszSpec: w!("*.awp") }])?;
            dialog.SetTitle(w!("Add a plugin in developer mode"))?;
            dialog.SetOptions(dialog.GetOptions()? | FOS_FILEMUSTEXIST | FOS_FORCEFILESYSTEM)?;
            let owner = (owner != 0).then_some(HWND(owner as *mut _));
            match dialog.Show(owner) {
                Ok(()) => {}
                Err(e) if e.code() == HRESULT::from_win32(ERROR_CANCELLED.0) => return Ok(None),
                Err(e) => return Err(e),
            }
            let name = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
            let path = name.to_string();
            CoTaskMemFree(Some(name.0 as *const _));
            path.map(|p| Some(PathBuf::from(p))).map_err(|_| windows::core::Error::from(windows::Win32::Foundation::E_FAIL))
        })();
        if com {
            CoUninitialize();
        }
        result.map_err(|e| format!("The Open dialog failed: {e}"))
    })
    .join()
    .unwrap_or_else(|_| Err("The Open dialog failed.".into()))
}

/// Asks for the `.awp` of a plugin to add in developer mode. None if nothing was chosen.
#[cfg(windows)]
#[tauri::command]
pub async fn pick_dev_plugin(window: tauri::WebviewWindow) -> Result<Option<String>, String> {
    let owner = window.hwnd().map(|h| h.0 as isize).unwrap_or(0);
    tauri::async_runtime::spawn_blocking(move || plugin_dialog(owner).map(|f| f.map(|f| f.to_string_lossy().into_owned())))
        .await
        .map_err(|e| e.to_string())?
}

/// Adds the plugin at `folder` (an `.awp`, or the folder of a plugin's files) in
/// developer mode: it is read from there, where it stays, at every start and whenever
/// its reload is pressed. What is not a plugin is not added, and says why. Nothing of it
/// runs yet: like an installed one, it waits to be turned on.
#[tauri::command]
pub fn add_dev_plugin(settings: State<'_, Settings>, folder: String) -> Result<PluginList, String> {
    let folder = PathBuf::from(folder);
    if with(|r| r.installed_file(&folder)) {
        return Err("That file is an installed plugin already. Choose the .awp where your build leaves it.".into());
    }
    let plugin = open_dev(&folder).map_err(|refused| format!("That cannot be added: {}", refused.reason))?;
    println!("plugins: {} is in developer mode ({})", plugin.id(), folder.display());
    with(|r| {
        if !r.dev.contains(&folder) {
            r.dev.push(folder);
        }
        r.scan();
        r.save(&settings);
        Ok(r.list(&HashSet::new()))
    })
}

/// Reads a plugin in developer mode again from its folder. What ran of it starts afresh,
/// and its check is due again when its files changed.
#[tauri::command]
pub fn reload_dev_plugin(settings: State<'_, Settings>, folder: String) -> Result<PluginList, String> {
    let folder = PathBuf::from(folder);
    with(|r| {
        let known = r.dev.contains(&folder) || r.plugins.iter().any(|p| p.kind == Kind::Folder && p.path == folder);
        if !known {
            return Err("That is not a plugin in developer mode.".into());
        }
        r.reload(&folder);
        r.save(&settings);
        Ok(r.list(&HashSet::new()))
    })
}

/// Takes a folder out of developer mode, with what was kept for its plugin. Its files
/// are the developer's: nothing in the folder is touched.
#[tauri::command]
pub fn remove_dev_plugin(settings: State<'_, Settings>, folder: String) -> Result<PluginList, String> {
    let folder = PathBuf::from(folder);
    with(|r| {
        if !r.dev.contains(&folder) {
            return Err("That is not a plugin in developer mode.".into());
        }
        r.dev.retain(|d| *d != folder);
        let id = r.plugins.iter().find(|p| p.path == folder).map(|p| p.id().to_string());
        if let Some(id) = id {
            r.forget(&id);
        }
        r.scan();
        r.save(&settings);
        Ok(r.list(&HashSet::new()))
    })
}

/// Removes a plugin, with everything kept for it: an installed one's file is deleted; one
/// in developer mode is taken out of it, its folder left as it is.
#[tauri::command]
pub fn remove_plugin(settings: State<'_, Settings>, id: String) -> Result<PluginList, String> {
    with(|r| {
        let p = r.plugin(&id).ok_or("That plugin is not installed.")?;
        if r.in_dev(p) {
            let folder = p.path.clone();
            if !r.dev.contains(&folder) {
                return Err("This plugin is loaded from a folder the app was started with (AW_PLUGIN_DEV), so it is not removed here.".into());
            }
            r.dev.retain(|d| *d != folder);
        } else {
            std::fs::remove_file(&p.path).map_err(|e| format!("Could not remove it: {e}"))?;
        }
        r.forget(&id);
        r.scan();
        r.save(&settings);
        Ok(r.list(&HashSet::new()))
    })
}

/// Deletes an installed `.awp` that could not be loaded (made for another version of the
/// format, damaged), by its file name as the list gives it. What was kept for its id goes
/// too, unless a plugin that did load has that id.
#[tauri::command]
pub fn remove_refused(settings: State<'_, Settings>, file: String) -> Result<PluginList, String> {
    with(|r| {
        let at = r
            .refused
            .iter()
            .position(|x| x.path.file_name().is_some_and(|f| f.to_string_lossy() == file))
            .ok_or("That file is not among the plugins that could not be loaded.")?;
        let refused = r.refused[at].clone();
        if !r.installed_file(&refused.path) {
            return Err("That plugin is loaded from its folder (AW_PLUGIN_DEV), not installed, so it is not deleted here.".into());
        }
        std::fs::remove_file(&refused.path).map_err(|e| format!("Could not remove it: {e}"))?;
        println!("plugins: deleted {} ({})", refused.path.display(), refused.reason);
        if let Some(id) = refused.id.clone().filter(|id| r.plugin(id).is_none()) {
            r.forget(&id);
        }
        r.scan();
        r.save(&settings);
        Ok(r.list(&HashSet::new()))
    })
}

/// What can be deleted when cleaning up (`cleanup.rs`): the folders programs were
/// unpacked and compiled into (`<programs>/<id>/<fingerprint>`) for plugins that are gone
/// or are another version now, and a plugin half taken in that is older than `written`.
pub fn stale_files(written: std::time::Duration) -> Vec<PathBuf> {
    let (dir, cache, now) = with(|r| {
        let now: HashMap<String, String> = r.plugins.iter().map(|p| (p.id().to_string(), p.fingerprint.clone())).collect();
        (r.dir.clone(), r.cache.clone(), now)
    });
    let mut stale = Vec::new();
    for entry in cache.and_then(|c| std::fs::read_dir(c).ok()).into_iter().flatten().flatten() {
        match now.get(entry.file_name().to_string_lossy().as_ref()) {
            None => stale.push(entry.path()),
            Some(fingerprint) => {
                for version in std::fs::read_dir(entry.path()).into_iter().flatten().flatten() {
                    if version.file_name() != fingerprint.as_str() {
                        stale.push(version.path());
                    }
                }
            }
        }
    }
    if let Some(part) = dir.map(|d| d.join(".new.awp.part"))
        && std::fs::metadata(&part).and_then(|m| m.modified()).is_ok_and(|at| at.elapsed().is_ok_and(|d| d > written))
    {
        stale.push(part);
    }
    stale
}

/// Compiled modules, by plugin version and module path: compiled once for every source.
static COMPILED: Mutex<Option<HashMap<(String, String), aw_wasm::AudioModule>>> = Mutex::new(None);

/// A plugin's module, compiled (or read from what was compiled before, kept beside the
/// plugin's unpacked programs: `<programs>/<id>/<fingerprint>/compiled/`).
fn audio_module(p: &Plugin, module: &str, cache: Option<&Path>) -> anyhow::Result<aw_wasm::AudioModule> {
    let key = (p.fingerprint.clone(), module.to_string());
    let mut compiled = COMPILED.lock().unwrap_or_else(|e| e.into_inner());
    let map = compiled.get_or_insert_with(HashMap::new);
    if let Some(m) = map.get(&key) {
        return Ok(m.clone());
    }
    let bytes = p.read(module)?;
    let file = cache.map(|c| {
        let base = c.join(p.id());
        // Other versions' folders go, as when programs are unpacked.
        if let Ok(old) = std::fs::read_dir(&base) {
            for f in old.flatten() {
                if f.file_name() != p.fingerprint.as_str() {
                    let _ = std::fs::remove_dir_all(f.path());
                }
            }
        }
        base.join(&p.fingerprint).join("compiled").join(format!("{}.sealed", module.replace('/', "_")))
    });
    let started = std::time::Instant::now();
    // The compiled module is machine code that is run as it is read, so it is kept
    // sealed for this Windows user (`crypto::protect`): a file that anything else wrote
    // or changed does not open, and the module is compiled again.
    let read = || {
        let sealed = std::fs::read(file.as_deref()?).ok()?;
        aw_social::crypto::unprotect(&sealed).ok()
    };
    let write = |compiled: &[u8]| {
        let Some(file) = file.as_deref() else { return };
        if let Some(dir) = file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(sealed) = aw_social::crypto::protect(compiled) {
            let _ = std::fs::write(file, sealed);
        }
    };
    let m = aw_wasm::AudioModule::load(&bytes, Some(&aw_wasm::Kept { read: &read, write: &write }))?;
    println!("plugins: {}'s {module} ready in {} ms", p.id(), started.elapsed().as_millis());
    map.insert(key, m.clone());
    Ok(m)
}

/// A running audio filter, as the mixer runs it.
struct AudioFilter(aw_wasm::AudioFilter);

impl aw_mixer::plugin::PluginAudio for AudioFilter {
    fn process(&mut self, channel: usize, samples: &mut [f32]) -> Result<(), String> {
        self.0.process(channel, samples).map_err(|e| format!("{e:#}"))
    }
    fn set(&mut self, setting: u32, value: f32) {
        if let Err(e) = self.0.set(setting, value) {
            eprintln!("plugins: a value could not be set: {e:#}");
        }
    }
}

/// A suppressor part as a filter on a Studio audio source (role `studio.audio-filter`),
/// for the mixer: None unless its plugin is on and working and the part can be used here.
pub fn audio_part(part: &str) -> Option<Arc<aw_mixer::plugin::PluginAudioPart>> {
    with(|r| {
        let (id, part_id) = part.split_once('/')?;
        let p = r.plugin(id)?;
        if !r.active(p) || r.status(p).unavailable.contains_key(part_id) {
            return None;
        }
        let s = p.manifest.suppressor.iter().find(|s| s.id == part_id)?;
        if !s.role.iter().any(|x| x.name == "studio.audio-filter") {
            return None;
        }
        let kept = r.part_defaults(id, part_id).cloned();
        let settings = s
            .setting
            .iter()
            .map(|st| {
                let (min, max) = st.range();
                aw_mixer::plugin::PluginAudioValue {
                    key: st.key.clone(),
                    default: kept.as_ref().and_then(|k| k.get(&st.key)).map_or(st.default, |v| st.fit(*v)),
                    min,
                    max,
                }
            })
            .collect();
        let own_map = r.own(p);
        let own: Vec<f32> = p.manifest.plugin.setting.iter().map(|st| own_map[&st.key]).collect();
        let (plugin, module, cache, name) = (p.clone(), s.module.clone(), r.cache.clone(), part.to_string());
        Some(Arc::new(aw_mixer::plugin::PluginAudioPart {
            // The plugin's own values are given when a filter is made: a change makes it afresh.
            version: format!("{} {own:?}", p.fingerprint),
            settings,
            make: Box::new(move |channels, values| {
                let m = audio_module(&plugin, &module, cache.as_deref()).map_err(|e| format!("{e:#}"))?;
                let log_name = name.clone();
                // A block of up to 10 ms, as the Studio's capture hands over.
                let f = m.filter(channels, 480, values, &own, Arc::new(move |l: &str| println!("plugin {log_name}: {l}"))).map_err(|e| format!("{e:#}"))?;
                Ok(Box::new(AudioFilter(f)) as Box<dyn aw_mixer::plugin::PluginAudio>)
            }),
        }))
    })
}

/// When a plugin's encoder stopped mid-stream, until when none is started: the streams
/// that are on carry on with the system's encoder meanwhile, rather than each starting a
/// program that may stop again.
static ENCODERS_REST_UNTIL: Mutex<Option<std::time::Instant>> = Mutex::new(None);
const ENCODER_REST: std::time::Duration = std::time::Duration::from_secs(60);

/// The program that encodes H.264 in the hardware encoder's place (role
/// `video.h264-encoder`), or HEVC for a Studio recording (`video.hevc-encoder`): the
/// first part with `role` of a plugin that is on and can work here, by its full name,
/// with what starting it takes. Whether it takes a given card and
/// stream is the program's to say when it is opened. The app knows no more of it than
/// that: what encodes is the plugin's business.
pub fn encoder_program(role: &str) -> Option<(String, aw_encode::h264::ProgramSpec)> {
    if ENCODERS_REST_UNTIL.lock().unwrap_or_else(|e| e.into_inner()).is_some_and(|until| std::time::Instant::now() < until) {
        return None;
    }
    let (p, part_id, name, path, cache, own) = with(|r| {
        r.plugins.iter().filter(|p| r.active(p)).find_map(|p| {
            let unavailable = r.status(p).unavailable;
            // A decoder is found the same way: the two kinds are both a program for a stream.
            let e = p.manifest.encoder.iter().chain(&p.manifest.decoder).find(|e| e.role.iter().any(|x| x.name == role) && !unavailable.contains_key(&e.id))?;
            let path = e.program.get(platform())?.clone();
            Some((p.clone(), e.id.clone(), e.name.clone(), path, r.cache.clone()?, r.own(p)))
        })
    })?;
    let part = format!("{}/{part_id}", p.id());
    let program = match p.program(&cache, &path) {
        Ok(program) => program,
        Err(e) => {
            part_problem(&part, &format!("Its program could not be unpacked: {e:#}"));
            return None;
        }
    };
    let folder = program.parent().map(Path::to_path_buf).unwrap_or(cache);
    let id = p.id().to_string();
    Some((
        part,
        aw_encode::h264::ProgramSpec {
            name,
            program,
            folder,
            settings: own,
            priority: "off",
            log: Arc::new(move |line| println!("plugin {id}: {line}")),
        },
    ))
}

/// Encoder `part`'s program stopped while it was encoding a stream.
pub fn encoder_stopped(part: &str, why: &str) {
    part_problem(part, why);
    *ENCODERS_REST_UNTIL.lock().unwrap_or_else(|e| e.into_inner()) = Some(std::time::Instant::now() + ENCODER_REST);
}

/// The part that makes a game share's controllers (role `game.controller`): the first
/// such part of a plugin that is on and can work here, by its full name, with its plugin's
/// name. The app knows no more of it than that: what a controller is to this PC is the
/// plugin's business.
pub fn controller_maker() -> Option<(String, String)> {
    with(|r| {
        r.plugins.iter().filter(|p| r.active(p)).find_map(|p| {
            let unavailable = r.status(p).unavailable;
            p.manifest
                .controller
                .iter()
                .find(|c| c.program.contains_key(platform()) && c.role.iter().any(|x| x.name == "game.controller") && !unavailable.contains_key(&c.id))
                .map(|c| (format!("{}/{}", p.id(), c.id), p.manifest.plugin.name.clone()))
        })
    })
}

/// Whether controller maker `part` may still run: its plugin is on and it can work here.
pub fn controller_usable(part: &str) -> bool {
    usable(part).is_ok()
}

/// Starts the controller maker's program and greets it; with it, the part's full name.
/// What goes wrong is kept as the part's problem, for the Plugins page.
pub fn start_controllers() -> Result<(String, aw_plugin::controller::Controllers), String> {
    let (part, _) = controller_maker().ok_or("Controllers need a plugin that makes them on this PC (Settings › System › Plugins). None is on.")?;
    let (p, part_id) = usable(&part)?;
    let (cache, own) = with(|r| (r.cache.clone(), r.own(&p)));
    let started = (|| -> anyhow::Result<aw_plugin::controller::Controllers> {
        let path = p
            .manifest
            .controller
            .iter()
            .find(|c| c.id == part_id)
            .and_then(|c| c.program.get(platform()))
            .ok_or_else(|| anyhow::anyhow!("it has no program for this system"))?;
        let cache = cache.ok_or_else(|| anyhow::anyhow!("there is no folder to run it from"))?;
        let program = p.program(&cache, path)?;
        let folder = program.parent().map(Path::to_path_buf).unwrap_or(cache);
        let id = p.id().to_string();
        aw_plugin::controller::Controllers::start(&program, &folder, &adapter(), &own, move |line| println!("plugin {id}: {line}"))
    })();
    match started {
        Ok(controllers) => {
            with(|r| r.problems.remove(&part));
            Ok((part, controllers))
        }
        Err(e) => {
            let why = format!("Its program would not start: {e:#}");
            controller_problem(&part, &why);
            Err(format!("{} cannot make controllers: {e:#}", p.manifest.plugin.name))
        }
    }
}

/// What last went wrong with controller maker `part` while it ran.
pub fn controller_problem(part: &str, why: &str) {
    with(|r| r.problems.insert(part.to_string(), why.to_string()));
}

/// A part of a plugin that is on and can work here, by its full name (`<plugin>/<part>`).
fn usable(part: &str) -> Result<(Plugin, String), String> {
    let (id, part_id) = part.split_once('/').ok_or("That is not a plugin's part.")?;
    with(|r| {
        let p = r.plugin(id).ok_or("That plugin is not installed.")?;
        if !r.active(p) || r.status(p).unavailable.contains_key(part_id) {
            return Err("That plugin is off, or cannot work on this PC.".to_string());
        }
        Ok((p.clone(), part_id.to_string()))
    })
}

/// One file of a plugin's game pages (`gamepages.rs`): only under `games/`, only of a
/// plugin that is on and can work here, and only for the version loaded now.
pub fn game_file(id: &str, fingerprint: &str, file: &str) -> Result<Vec<u8>, String> {
    let plugin = with(|r| {
        let p = r.plugin(id).ok_or("That plugin is not installed.")?;
        if !r.active(p) || p.fingerprint != fingerprint || p.manifest.game.is_empty() || !file.starts_with("games/") {
            return Err("That plugin has no such page now.".to_string());
        }
        Ok(p.clone())
    })?;
    plugin.read(file).map_err(|e| format!("{e:#}"))
}

/// The folder game `part` (`<plugin>/<game>`) keeps its files in (`gamepages.rs`): only
/// for a game of a plugin that is on. It may not be there yet.
pub fn game_files_dir(part: &str) -> Result<PathBuf, String> {
    let (plugin, game) = usable(part)?;
    if !plugin.manifest.game.iter().any(|g| g.id == game) {
        return Err("That is not a game.".into());
    }
    let base = with(|r| r.dir.clone()).and_then(|d| d.parent().map(Path::to_path_buf)).ok_or("There is no folder to keep a game's files in.")?;
    Ok(base.join("game-files").join(plugin.id()).join(game))
}

/// A part's WebAssembly module, for the page to run: a suppressor whose role is
/// `voice.noise-suppressor` (on the voice microphone), or a share (its packets and widget).
#[tauri::command]
pub fn plugin_module(part: String) -> Result<tauri::ipc::Response, String> {
    let (plugin, part_id) = usable(&part)?;
    let m = &plugin.manifest;
    let module = if let Some(s) = m.suppressor.iter().find(|s| s.id == part_id) {
        if !s.role.iter().any(|r| r.name == "voice.noise-suppressor") {
            return Err("That part is not for the voice microphone.".into());
        }
        s.module.clone()
    } else if let Some(s) = m.share.iter().find(|s| s.id == part_id) {
        s.module.clone()
    } else {
        return Err("That plugin has no such module.".into());
    };
    let bytes = plugin.read(&module).map_err(|e| format!("{e:#}"))?;
    Ok(tauri::ipc::Response::new(bytes))
}

/// The pipe `program` sends its own sound on, when a share part of a plugin that is on
/// and can work here says so (`audio = { pipe = ... }`): the app reads it there instead of
/// capturing the program, for the call's shared audio and the Studio alike. Only while
/// the pipe is there: a program that does not serve it now (its browser extension is
/// off, say) is captured like any other.
pub fn audio_pipe(program: &str) -> Option<String> {
    declared_audio_pipe(program).filter(|pipe| pipe_is_there(pipe))
}

/// Whether someone serves `\\.\pipe\<name>` right now. Asking does not connect to it.
fn pipe_is_there(name: &str) -> bool {
    use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
    let path = windows::core::HSTRING::from(format!(r"\\.\pipe\{name}"));
    // Every instance busy (the wait runs out) still means it is there.
    unsafe { windows::Win32::System::Pipes::WaitNamedPipeW(&path, 1) }.as_bool()
        || windows::core::Error::from_thread().code() != ERROR_FILE_NOT_FOUND.to_hresult()
}

fn declared_audio_pipe(program: &str) -> Option<String> {
    with(|r| {
        r.plugins.iter().filter(|p| r.active(p)).find_map(|p| {
            let unavailable = r.status(p).unavailable;
            p.manifest
                .share
                .iter()
                .filter(|s| !unavailable.contains_key(&s.id) && s.program.eq_ignore_ascii_case(program))
                .find_map(|s| s.audio.as_ref().map(|a| a.pipe.clone()))
        })
    })
}

/// A share part's program as it stands now, for the share picker.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareProgram {
    /// `<plugin>/<part>`.
    part: String,
    /// The program is running, whether it plays anything now or not.
    running: bool,
    /// It sends its own sound now: the part's audio pipe is open (a browser's extension is
    /// linked, say), so sharing it needs nothing to be playing first.
    sends: bool,
    /// What people call the program ("Google Chrome"), or its executable's name while it
    /// is not running.
    name: String,
}

/// The share parts of plugins that are on and can work here, each with how its program
/// stands: the share picker offers a part from these, not only once its program makes a
/// sound.
#[tauri::command]
pub async fn plugin_share_programs() -> Result<Vec<ShareProgram>, String> {
    use aw_capture::processes;
    let parts = with(|r| {
        let mut parts = Vec::new();
        for p in r.plugins.iter().filter(|p| r.active(p)) {
            let unavailable = r.status(p).unavailable;
            for s in p.manifest.share.iter().filter(|s| !unavailable.contains_key(&s.id)) {
                parts.push((format!("{}/{}", p.id(), s.id), s.program.clone(), s.audio.as_ref().map(|a| a.pipe.clone())));
            }
        }
        parts
    });
    tauri::async_runtime::spawn_blocking(move || {
        let procs = processes::snapshot().map_err(|e| format!("{e:#}"))?;
        Ok(parts
            .into_iter()
            .map(|(part, program, pipe)| {
                let app = processes::find_app(&procs, &program);
                ShareProgram {
                    part,
                    running: app.is_some(),
                    sends: app.is_some() && pipe.as_deref().is_some_and(pipe_is_there),
                    name: app.map_or_else(|| processes::exe_stem(&program), |pid| processes::display_name(pid, &program)),
                }
            })
            .collect())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// A widget part, ready for the page to draw: its layout, glyphs and pictures.
#[tauri::command]
pub fn plugin_widget(part: String) -> Result<aw_plugin::Widget, String> {
    let (plugin, part_id) = usable(&part)?;
    plugin.widget(&part_id).map_err(|e| format!("{e:#}"))
}

/// A widget's newest picture, as the page drew it for the Studio: every layer that shows
/// the widget takes it from here.
#[derive(Default)]
pub struct WidgetPicture {
    /// Width, height, blue-green-red-alpha pixels, and its number (counting from 1).
    newest: Mutex<Option<(u32, u32, Arc<Vec<u8>>, u64)>>,
}

impl WidgetPicture {
    /// The newest picture, if it is newer than picture `taken`.
    pub fn newer_than(&self, taken: u64) -> Option<(u32, u32, Arc<Vec<u8>>, u64)> {
        self.newest.lock().unwrap().as_ref().filter(|n| n.3 > taken).cloned()
    }
}

static WIDGET_PICTURES: Mutex<Option<HashMap<String, Arc<WidgetPicture>>>> = Mutex::new(None);

/// Widget part `part`'s picture, made empty the first time it is asked for.
pub fn widget_picture(part: &str) -> Arc<WidgetPicture> {
    WIDGET_PICTURES.lock().unwrap().get_or_insert_with(HashMap::new).entry(part.to_string()).or_default().clone()
}

/// The page's newest drawing of a widget for the Studio. The body is the part's name's
/// length (u16, little-endian), the name, the width and height (u32 each), then the pixels
/// as red, green, blue, alpha.
#[tauri::command]
pub fn widget_frame(request: Request<'_>) -> Result<(), String> {
    let InvokeBody::Raw(body) = request.body() else {
        return Err("A widget's picture comes as bytes.".into());
    };
    let bad = || "That is not a widget's picture.".to_string();
    let n = u16::from_le_bytes(body.get(..2).ok_or_else(bad)?.try_into().unwrap()) as usize;
    let part = std::str::from_utf8(body.get(2..2 + n).ok_or_else(bad)?).map_err(|_| bad())?;
    let at = 2 + n;
    let size = |i: usize| -> Result<u32, String> { Ok(u32::from_le_bytes(body.get(i..i + 4).ok_or_else(bad)?.try_into().unwrap())) };
    let (width, height) = (size(at)?, size(at + 4)?);
    let pixels = body.get(at + 8..).ok_or_else(bad)?;
    if width == 0 || height == 0 || width > 3840 || height > 2160 || pixels.len() != (width * height * 4) as usize {
        return Err(bad());
    }
    let (plugin, part_id) = usable(part)?;
    let w = plugin.manifest.widget.iter().find(|w| w.id == part_id).ok_or("That is not a widget part.")?;
    if !w.role.iter().any(|r| r.name == "studio.video-source") {
        return Err("That widget is not for the Studio.".into());
    }
    let mut bgra = pixels.to_vec();
    for px in bgra.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    let picture = widget_picture(part);
    let mut newest = picture.newest.lock().unwrap();
    let number = newest.as_ref().map_or(0, |n| n.3) + 1;
    *newest = Some((width, height, Arc::new(bgra), number));
    Ok(())
}

/// A widget's newest picture as a JPEG, for the Studio's source list.
pub fn widget_thumbnail(part: &str) -> anyhow::Result<Vec<u8>> {
    let (width, height, bgra, _) = widget_picture(part).newer_than(0).ok_or_else(|| anyhow::anyhow!("the widget has drawn nothing yet"))?;
    aw_capture::snapshot::jpeg_of_picture(&aw_capture::snapshot::Picture { width, height, pixels: bgra.to_vec() })
}

/// Links to programs on this PC that are open for shares' modules, by number.
static LINKS: Mutex<Option<HashMap<u32, Arc<Link>>>> = Mutex::new(None);
static NEXT_LINK: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
/// A line on a link is at most this long, as Ripple's own limit.
const MOST_LINE: usize = 64 * 1024;

struct Link {
    pipe: Mutex<std::fs::File>,
    open: std::sync::atomic::AtomicBool,
}

/// Opens the program link a share's plugin declares (`local_app`): a named pipe on this
/// PC. Each line the program sends goes to `out`; an empty message means it closed.
#[tauri::command]
pub fn plugin_link_open(part: String, out: tauri::ipc::Channel<String>) -> Result<u32, String> {
    use std::os::windows::io::AsRawHandle;
    use std::sync::atomic::Ordering;
    let (plugin, part_id) = usable(&part)?;
    if !plugin.manifest.share.iter().any(|s| s.id == part_id) {
        return Err("That part is not a share.".into());
    }
    let pipe = plugin.manifest.permissions.local_app.as_ref().ok_or("That plugin links to no program.")?.pipe.clone();
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(format!(r"\\.\pipe\{pipe}"))
        .map_err(|_| format!("{} is not running.", plugin.manifest.share.iter().find(|s| s.id == part_id).map_or("The program", |s| s.program.trim_end_matches(".exe"))))?;
    let reader = file.try_clone().map_err(|e| e.to_string())?;
    let link = Arc::new(Link { pipe: Mutex::new(file), open: true.into() });
    let id = NEXT_LINK.fetch_add(1, Ordering::Relaxed);
    LINKS.lock().unwrap().get_or_insert_with(HashMap::new).insert(id, link.clone());
    std::thread::Builder::new()
        .name(format!("plugin link {part}"))
        .spawn(move || {
            use std::io::Read;
            // A blocking read on a pipe opened this way would hold up writes on it until
            // something came, so it reads only what is waiting.
            let handle = windows::Win32::Foundation::HANDLE(reader.as_raw_handle());
            let mut reader = reader;
            let mut line: Vec<u8> = Vec::new();
            // A line longer than the limit is dropped whole, never cut: half a line is not
            // something the module can read.
            let mut over = false;
            let mut buf = vec![0u8; 16 * 1024];
            while link.open.load(Ordering::Relaxed) {
                let mut waiting = 0u32;
                let ok = unsafe { windows::Win32::System::Pipes::PeekNamedPipe(handle, None, 0, None, Some(&mut waiting), None) };
                if ok.is_err() {
                    break;
                }
                if waiting == 0 {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                    continue;
                }
                let want = (waiting as usize).min(buf.len());
                let Ok(n) = reader.read(&mut buf[..want]) else { break };
                if n == 0 {
                    break;
                }
                for &b in &buf[..n] {
                    if b == b'\n' {
                        let text = String::from_utf8_lossy(&line).trim_end_matches('\r').to_string();
                        line.clear();
                        if over {
                            println!("plugins: {part}'s program sent a line longer than {MOST_LINE} bytes; it was dropped");
                            over = false;
                        } else if !text.is_empty() && out.send(text).is_err() {
                            link.open.store(false, Ordering::Relaxed);
                        }
                    } else if line.len() < MOST_LINE {
                        line.push(b);
                    } else {
                        over = true;
                    }
                }
            }
            link.open.store(false, Ordering::Relaxed);
            let _ = out.send(String::new());
            if let Some(links) = LINKS.lock().unwrap().as_mut() {
                links.remove(&id);
            }
        })
        .map_err(|e| e.to_string())?;
    Ok(id)
}

/// Sends one line to an open program link.
#[tauri::command]
pub fn plugin_link_write(link: u32, line: String) -> Result<(), String> {
    use std::io::Write;
    if line.len() >= MOST_LINE || line.contains('\n') {
        return Err("That line is too long, or more than one.".into());
    }
    let l = LINKS.lock().unwrap().as_ref().and_then(|m| m.get(&link).cloned()).ok_or("That link is closed.")?;
    let mut pipe = l.pipe.lock().unwrap();
    pipe.write_all(format!("{line}\n").as_bytes()).map_err(|_| "The program closed the link.".to_string())
}

/// Closes a program link.
#[tauri::command]
pub fn plugin_link_close(link: u32) {
    if let Some(l) = LINKS.lock().unwrap().as_mut().and_then(|m| m.remove(&link)) {
        l.open.store(false, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Opens one of a plugin's credits (by its place in the list) in the default browser: the
/// code base's repository or the company's site, as the plugin declares it.
#[tauri::command]
pub fn open_plugin_credit(id: String, credit: usize) -> Result<(), String> {
    let url = with(|r| Some(r.plugin(&id)?.manifest.plugin.credit.get(credit)?.url.clone())).ok_or("That plugin has no such credit.")?;
    open_https(&url)
}

/// Opens the link a widget's button reads (`open:<name>`) in the default browser. It comes
/// from a plugin's module, and on a listener's PC from the sharer's packets, so only a plain
/// `https` address is opened; the button names the host it leads to.
#[tauri::command]
pub fn open_widget_link(url: String) -> Result<(), String> {
    let url = widget_link(&url).ok_or("That is not a link the app opens.")?;
    open_https(&url)
}

/// A widget's link as the app opens it, or None: `https`, at most 2048 characters, a host
/// and no user name, only the characters a link is written with, and commas written as
/// `%2C` so Explorer takes the whole link as one.
fn widget_link(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://")?;
    let host = &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())];
    let plain = url.bytes().all(|b| b.is_ascii_graphic() && !b"\"<>\\^`{|}".contains(&b));
    if url.len() > 2048 || host.is_empty() || host.contains('@') || !plain {
        return None;
    }
    Some(url.replace(',', "%2C"))
}

/// Opens a web address someone wrote in a chat, in the user's browser: `http` or `https`,
/// and otherwise held to what a widget's link is (a host, no user name, only the characters
/// an address is written with). What it is was in front of the user, who clicked it.
#[tauri::command]
pub fn open_chat_link(url: String) -> Result<(), String> {
    let link = chat_link(&url).ok_or("That is not a link the app opens.")?;
    std::process::Command::new("explorer.exe")
        .arg(link)
        .spawn()
        .map(drop)
        .map_err(|e| format!("Could not open the browser: {e}."))
}

fn chat_link(url: &str) -> Option<String> {
    let scheme = ["https://", "http://"].into_iter().find(|s| url.len() >= s.len() && url[..s.len()].eq_ignore_ascii_case(s))?;
    let rest = &url[scheme.len()..];
    let checked = widget_link(&format!("https://{rest}"))?;
    Some(format!("{scheme}{}", &checked["https://".len()..]))
}

fn open_https(url: &str) -> Result<(), String> {
    if !url.starts_with("https://") {
        return Err("That is not a link the app opens.".into());
    }
    std::process::Command::new("explorer.exe")
        .arg(url)
        .spawn()
        .map(drop)
        .map_err(|e| format!("Could not open the browser: {e}."))
}

/// Opens a dependency's page, or one of its downloads (by label), in the default
/// browser. Only links the plugin declares can be opened.
#[tauri::command]
pub fn open_plugin_link(id: String, dependency: String, download: Option<String>) -> Result<(), String> {
    let url = with(|r| {
        let dep = r.plugin(&id)?.manifest.dependency.iter().find(|d| d.id == dependency)?.clone();
        match download {
            Some(label) => dep.download.iter().find(|d| d.label == label).map(|d| d.url.clone()),
            None => dep.page.clone(),
        }
    })
    .ok_or("That plugin has no such link.")?;
    open_https(&url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_widget_opens_only_plain_https_links() {
        assert_eq!(widget_link("https://www.youtube.com/watch?v=abc&list=PL1").as_deref(), Some("https://www.youtube.com/watch?v=abc&list=PL1"));
        assert_eq!(widget_link("https://example.com/a,b").as_deref(), Some("https://example.com/a%2Cb"));
        // A chat's link may be plain http; anything else is not opened.
        assert_eq!(chat_link("http://example.com/a?b=1").as_deref(), Some("http://example.com/a?b=1"));
        assert_eq!(chat_link("HTTPS://example.com/").as_deref(), Some("https://example.com/"));
        for bad in ["javascript:alert(1)", "file:///C:/x", "https://user@example.com/", "https://", "http://exa mple.com", "ftp://example.com"] {
            assert!(chat_link(bad).is_none(), "{bad}");
        }
        for bad in ["http://example.com", "file:///C:/x", "https://", "https:///path", "https://user@example.com/", "https://example.com/a b", "https://example.com/\"x", "https://example.com/\u{e9}", "javascript:alert(1)"] {
            assert_eq!(widget_link(bad), None, "{bad}");
        }
        assert_eq!(widget_link(&format!("https://example.com/{}", "a".repeat(2100))), None);
    }

    const TOML: &str = r#"
[plugin]
id = "two-part"
name = "Two Part"
version = "1.0.0"
api = 1
author = "Someone"
description = "A test."

[[effect]]
id = "shader"
name = "Shader"
shader = "video/a.wgsl"
passes = ["fs_a"]

[[effect.role]]
name = "studio.video-filter"

[[effect]]
id = "native"
name = "Native"

[[effect.role]]
name = "studio.video-filter"

[effect.helper]
windows-x64 = "native/windows-x64/check.exe"

[check]
windows-x64 = "native/windows-x64/check.exe"

[permissions]
native_code = true

[[dependency]]
id = "card"
name = "A card"
kind = "hardware"
parts = ["native"]
platforms = ["windows-x64"]
page = "https://example.com/card"

[[dependency]]
id = "runtime"
name = "A runtime"
kind = "software"
platforms = ["windows-x64"]
page = "https://example.com/runtime"

[[dependency.download]]
label = "Series 20"
url = "https://download.example.com/20.exe"
"#;

    /// The test plugin, in a folder of its own each time: tests run side by side.
    fn plugin() -> Plugin {
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("aw-plugins-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("video")).unwrap();
        std::fs::create_dir_all(dir.join("native/windows-x64")).unwrap();
        std::fs::write(dir.join("plugin.toml"), TOML).unwrap();
        std::fs::write(dir.join("video/a.wgsl"), "x").unwrap();
        std::fs::write(dir.join("native/windows-x64/check.exe"), "x").unwrap();
        Plugin::open(&dir).unwrap()
    }

    fn registry(record: Option<CheckRecord>) -> (Registry, Plugin) {
        let p = plugin();
        let mut r = Registry::default();
        r.plugins.push(p.clone());
        r.on.push(p.id().to_string());
        if let Some(record) = record {
            r.checks.insert(p.id().to_string(), record);
        }
        (r, p)
    }

    fn record(p: &Plugin, passed: bool, needs: &[(&str, Option<&str>)]) -> CheckRecord {
        CheckRecord {
            fingerprint: p.fingerprint.clone(),
            passed,
            reason: (!passed).then(|| "Something is missing".into()),
            needs: needs
                .iter()
                .map(|(d, x)| Need { dependency: d.to_string(), download: x.map(str::to_string) })
                .collect(),
            parts: vec![],
        }
    }

    #[test]
    fn a_plugin_not_checked_yet_cannot_be_on() {
        let (r, p) = registry(None);
        let s = r.status(&p);
        assert_eq!(s.check, "unchecked");
        assert!(s.blocked.is_some() && !r.active(&p));
    }

    #[test]
    fn what_is_missing_decides_what_cannot_work() {
        let p = plugin();
        // The card only one part needs: that part goes, the plugin stays.
        let (r, _) = registry(Some(record(&p, false, &[("card", None)])));
        let s = r.status(&p);
        assert!(s.blocked.is_none() && r.active(&p));
        assert!(s.unavailable.contains_key("native") && !s.unavailable.contains_key("shader"));
        assert_eq!(s.missing[0].link, Some("page"));
        // The runtime every part needs: the plugin cannot be on. The check picked the
        // installer, so the button is that download.
        let (r, _) = registry(Some(record(&p, false, &[("runtime", Some("Series 20"))])));
        let s = r.status(&p);
        assert!(s.blocked.is_some() && !r.active(&p));
        assert_eq!(s.missing[0].link, Some("download"));
        assert_eq!(s.missing[0].host.as_deref(), Some("download.example.com"));
        // Passed: nothing missing.
        let (r, _) = registry(Some(record(&p, true, &[])));
        assert_eq!(r.status(&p).check, "passed");
        assert!(r.active(&p));
        // A pass for another version of the plugin counts for nothing.
        let mut old = record(&p, true, &[]);
        old.fingerprint = "something else".into();
        let (r, _) = registry(Some(old));
        assert_eq!(r.status(&p).check, "unchecked");
        assert_eq!(r.due().len(), 1);
    }

    #[test]
    fn no_check_runs_for_a_plugin_that_was_never_turned_on() {
        // Added and left off: its program is not run.
        let (mut r, p) = registry(None);
        r.on.clear();
        assert!(r.due().is_empty());
        // Turned on: now it is.
        r.on.push(p.id().to_string());
        assert_eq!(r.due().len(), 1);
        // Failed and so off again: checked again, so what was missing can be put in.
        let (mut r, _) = registry(Some(record(&p, false, &[("runtime", None)])));
        r.on.clear();
        assert_eq!(r.due().len(), 1);
        // Passed: not run again, on or off.
        let (r, _) = registry(Some(record(&p, true, &[])));
        assert!(r.due().is_empty());
    }

    #[test]
    fn an_installed_plugin_is_signed_by_the_key_its_id_belongs_to() {
        // Not signed: refused whatever is remembered.
        assert!(not_the_authors(None, None).unwrap().contains("not signed"));
        assert!(not_the_authors(None, Some(OWN_KEY)).is_some());
        // The first key seen is taken, and the same key after.
        assert_eq!(not_the_authors(Some(OWN_KEY), None), None);
        assert_eq!(not_the_authors(Some(OWN_KEY), Some(OWN_KEY)), None);
        // Another key under a known id is refused, naming both.
        let other = "00".repeat(64);
        let why = not_the_authors(Some(&other), Some(OWN_KEY)).unwrap();
        assert!(why.contains(&aw_plugin::sign::short(&other)) && why.contains(&aw_plugin::sign::short(OWN_KEY)), "{why}");
    }
}
