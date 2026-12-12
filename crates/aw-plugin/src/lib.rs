//! Plugins: extra parts of Anchor Watch that someone else can write. A plugin is one
//! `.awp` file (a zip archive) or, while it is being written, a folder with the same
//! files. At its top is `plugin.toml` ([`manifest`]), which says what the plugin adds to
//! the app, the variables the user can set, and what it needs that it does not carry.
//!
//! The app cannot tell by itself whether what a plugin needs is on the PC (a graphics
//! card maker's runtime, a kind of card): the plugin carries a small program that looks
//! and says ([`check`]). Plugins are built around the app, never the other way round:
//! the app offers a few generic places to plug into, and knows nothing of what a plugin
//! does inside them.
//!
//! See `Plugins/PLUGIN-FORMAT.md` for the format as a plugin's author reads it.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

pub mod archive;
pub mod check;
pub mod controller;
pub mod decoder;
pub mod encoder;
pub mod helper;
pub mod layout;
pub mod list;
pub mod manifest;
pub mod release;
pub mod sign;

pub use manifest::{Dependency, DependencyKind, Manifest, Setting, SettingKind};

/// The version of the plugin format this app reads. A plugin written for another is
/// refused: there is no compatibility with older versions.
pub const API: u32 = 1;

/// The file at a plugin's top that holds the license texts of what it credits: required
/// when it credits anything.
pub const NOTICES: &str = "THIRD-PARTY-NOTICES.txt";

/// The systems a plugin can carry programs for.
pub const PLATFORMS: [&str; 2] = ["windows-x64", "windows-arm64"];

/// The system this app runs on, as plugins name it.
pub const fn platform() -> &'static str {
    if cfg!(target_arch = "aarch64") { "windows-arm64" } else { "windows-x64" }
}

/// A path inside a plugin: relative, with `/`, and nothing that could lead out of it.
pub fn check_path(path: &str) -> Result<()> {
    let bad = path.is_empty()
        || path.len() > 200
        || path.starts_with('/')
        || path.contains('\\')
        || path.contains(':')
        || path.split('/').any(|part| part.is_empty() || part == "." || part == "..")
        || path.chars().any(char::is_control);
    if bad {
        bail!("{path:?} is not a path inside the plugin (relative, with /, no ..)");
    }
    Ok(())
}

/// Where a plugin's files are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    /// An `.awp`, installed.
    Archive,
    /// A folder, while the plugin is being written.
    Folder,
}

/// A plugin that could not be opened, and why, named as well as it could be.
#[derive(Debug, Clone)]
pub struct Refused {
    pub path: PathBuf,
    pub id: Option<String>,
    pub name: Option<String>,
    pub reason: String,
}

/// A plugin, opened and checked.
#[derive(Debug, Clone)]
pub struct Plugin {
    pub manifest: Manifest,
    pub path: PathBuf,
    pub kind: Kind,
    /// Changes whenever any of its files does (SHA-256 over them, in hex). A check that
    /// passed holds until it changes.
    pub fingerprint: String,
    /// Who signed it (`sign`): the author's public key in hex, checked against every
    /// file. None for a plugin with no signature.
    pub signer: Option<String>,
}

impl Plugin {
    /// Opens an `.awp` or a folder.
    pub fn open(path: &Path) -> Result<Plugin, Refused> {
        let refuse = |head: Option<manifest::HeadAbout>, reason: String| Refused {
            path: path.to_path_buf(),
            id: head.as_ref().and_then(|h| h.id.clone()),
            name: head.and_then(|h| h.name),
            reason,
        };
        let kind = if path.is_dir() { Kind::Folder } else { Kind::Archive };
        let files = Files::open(path, &kind).map_err(|e| refuse(None, format!("{e:#}")))?;
        let text = files
            .read("plugin.toml")
            .and_then(|b| String::from_utf8(b).context("plugin.toml is not UTF-8"))
            .map_err(|e| refuse(None, format!("{e:#}")))?;
        let head = toml::from_str::<manifest::Head>(&text).ok().map(|h| h.plugin);
        let manifest = Manifest::parse(&text).map_err(|e| refuse(head.clone(), format!("{e:#}")))?;
        // Every file it names for this system is there.
        let platform = platform();
        let mut named: Vec<&str> = Vec::new();
        for e in &manifest.effect {
            named.extend(e.shader.as_deref());
            named.extend(e.helper.as_ref().and_then(|h| h.get(platform)).map(String::as_str));
        }
        named.extend(manifest.suppressor.iter().map(|s| s.module.as_str()));
        named.extend(manifest.share.iter().map(|s| s.module.as_str()));
        named.extend(manifest.automation.iter().map(|a| a.module.as_str()));
        named.extend(manifest.source.iter().filter_map(|s| s.helper.get(platform)).map(String::as_str));
        named.extend(manifest.widget.iter().map(|w| w.layout.as_str()));
        named.extend(manifest.game.iter().map(|g| g.page.as_str()));
        named.extend(manifest.game.iter().filter_map(|g| g.glyph.as_deref()));
        named.extend(manifest.controller.iter().filter_map(|c| c.program.get(platform)).map(String::as_str));
        named.extend(manifest.encoder.iter().chain(&manifest.decoder).filter_map(|e| e.program.get(platform)).map(String::as_str));
        named.extend(manifest.check.get(platform).map(String::as_str));
        for name in named {
            if !files.has(name) {
                return Err(refuse(head, format!("{name} is named in plugin.toml but is not in the plugin")));
            }
        }
        // Each widget's layout reads, and the glyphs and pictures it names are what they
        // say they are.
        for w in &manifest.widget {
            if let Err(e) = read_widget(&files, &manifest, w) {
                return Err(refuse(head, format!("{}: {e:#}", w.layout)));
            }
        }
        // Each game's glyph is one the app can draw.
        for g in &manifest.game {
            if let Some(path) = &g.glyph
                && let Err(e) = files.read(path).and_then(|bytes| layout::glyph(&bytes))
            {
                return Err(refuse(head, format!("the glyph {path}: {e:#}")));
            }
        }
        if !manifest.plugin.credit.is_empty() && !files.has(NOTICES) {
            return Err(refuse(head, format!("it credits code bases but has no {NOTICES} with their license texts")));
        }
        let signer = match sign::signer(&files) {
            Ok(signer) => signer,
            Err(e) => return Err(refuse(head, format!("{e:#}"))),
        };
        Ok(Plugin {
            manifest,
            path: path.to_path_buf(),
            kind,
            fingerprint: files.fingerprint,
            signer,
        })
    }

    pub fn id(&self) -> &str {
        &self.manifest.plugin.id
    }

    /// One of its files.
    pub fn read(&self, name: &str) -> Result<Vec<u8>> {
        check_path(name)?;
        Files::open(&self.path, &self.kind)?.read(name)
    }

    /// A game part's glyph, made safe as a widget's are; None when it has none.
    pub fn game_glyph(&self, part: &str) -> Result<Option<String>> {
        let g = self.manifest.game.iter().find(|g| g.id == part).with_context(|| format!("{part} is not a game part"))?;
        g.glyph.as_ref().map(|path| layout::glyph(&self.read(path)?)).transpose()
    }

    /// A widget part, ready to draw: its layout, its glyphs made safe, its pictures.
    pub fn widget(&self, part: &str) -> Result<Widget> {
        let w = self.manifest.widget.iter().find(|w| w.id == part).with_context(|| format!("{part} is not a widget part"))?;
        read_widget(&Files::open(&self.path, &self.kind)?, &self.manifest, w)
    }

    /// The folder this system's programs run from: the plugin's own `native/<platform>`
    /// for a folder; for an `.awp`, that folder unpacked under `cache/<id>/<fingerprint>`
    /// (a program cannot run from inside a zip). Other versions' folders are removed.
    pub fn native(&self, cache: &Path) -> Result<PathBuf> {
        let prefix = format!("native/{}/", platform());
        if self.kind == Kind::Folder {
            return Ok(self.path.join(&prefix));
        }
        let base = cache.join(self.id());
        let dir = base.join(&self.fingerprint);
        let done = dir.join(".unpacked");
        if !done.exists() {
            let files = Files::open(&self.path, &self.kind)?;
            let Files { archive: Some(archive), .. } = &files else {
                bail!("the plugin is not an archive");
            };
            let _ = std::fs::remove_dir_all(&dir);
            for name in archive.names().filter(|n| n.starts_with(&prefix)) {
                let to = dir.join(&name[prefix.len()..]);
                if let Some(parent) = to.parent() {
                    std::fs::create_dir_all(parent).with_context(|| format!("making {}", parent.display()))?;
                }
                std::fs::write(&to, archive.file(name)?).with_context(|| format!("writing {}", to.display()))?;
            }
            std::fs::create_dir_all(&dir)?;
            std::fs::write(&done, b"")?;
        }
        if let Ok(others) = std::fs::read_dir(&base) {
            for other in others.flatten() {
                if other.file_name() != self.fingerprint.as_str() {
                    let _ = std::fs::remove_dir_all(other.path());
                }
            }
        }
        Ok(dir)
    }

    /// A program of this system's (`native/<platform>/...`), as a path on disk.
    pub fn program(&self, cache: &Path, path: &str) -> Result<PathBuf> {
        let prefix = format!("native/{}/", platform());
        let rest = path.strip_prefix(&prefix).with_context(|| format!("{path} is not for this system"))?;
        Ok(self.native(cache)?.join(rest))
    }
}

/// A widget, ready to draw: its layout, and the files it names, made safe. Glyphs are SVG
/// text with their colors taken out; pictures are `data:` URLs.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Widget {
    pub layout: layout::Layout,
    pub glyphs: std::collections::BTreeMap<String, String>,
    pub pictures: std::collections::BTreeMap<String, String>,
}

fn read_widget(files: &Files, manifest: &Manifest, part: &manifest::WidgetPart) -> Result<Widget> {
    let text = String::from_utf8(files.read(&part.layout)?).context("it is not UTF-8")?;
    let names = manifest.layout_names(part);
    let layout = layout::Layout::parse(&text, &names, &|path| files.has(path))?;
    let mut glyphs = std::collections::BTreeMap::new();
    let mut pictures = std::collections::BTreeMap::new();
    for path in layout.files() {
        let bytes = files.read(path)?;
        if path.to_ascii_lowercase().ends_with(".svg") {
            glyphs.insert(path.to_string(), layout::glyph(&bytes).with_context(|| format!("the glyph {path}"))?);
        } else {
            let mime = layout::picture(&bytes).with_context(|| format!("the picture {path}"))?;
            pictures.insert(path.to_string(), format!("data:{mime};base64,{}", base64(&bytes)));
        }
    }
    Ok(Widget { layout, glyphs, pictures })
}

/// Standard base64, with padding.
pub fn base64(bytes: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = (chunk[0] as u32) << 16 | (*chunk.get(1).unwrap_or(&0) as u32) << 8 | *chunk.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ABC[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// A plugin's files, wherever they are.
struct Files {
    archive: Option<archive::Archive>,
    folder: Option<PathBuf>,
    fingerprint: String,
}

/// A fingerprint as text: the first 16 bytes of a SHA-256, in hex (it names folders).
fn fingerprint_of(hash: [u8; 32]) -> String {
    hash[..16].iter().map(|b| format!("{b:02x}")).collect()
}

impl Files {
    fn open(path: &Path, kind: &Kind) -> Result<Files> {
        match kind {
            Kind::Archive => {
                let size = std::fs::metadata(path).with_context(|| format!("reading {}", path.display()))?.len();
                if size > archive::MOST {
                    bail!("the file is larger than 64 MB");
                }
                let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
                let fingerprint = fingerprint_of(aw_social::crypto::sha256(&bytes));
                Ok(Files {
                    archive: Some(archive::Archive::read(bytes)?),
                    folder: None,
                    fingerprint,
                })
            }
            Kind::Folder => {
                let mut names = Vec::new();
                walk(path, path, &mut names)?;
                names.sort();
                let mut hash = aw_social::crypto::Sha256::new();
                let mut total = 0u64;
                for name in &names {
                    let bytes = std::fs::read(path.join(name))?;
                    total += bytes.len() as u64;
                    if total > archive::MOST {
                        bail!("the folder holds more than 64 MB");
                    }
                    hash.update(name.as_bytes());
                    hash.update(&[0]);
                    hash.update(&(bytes.len() as u64).to_le_bytes());
                    hash.update(&bytes);
                }
                Ok(Files {
                    archive: None,
                    folder: Some(path.to_path_buf()),
                    fingerprint: fingerprint_of(hash.finish()),
                })
            }
        }
    }

    /// Every file's name.
    fn names(&self) -> Result<Vec<String>> {
        match (&self.archive, &self.folder) {
            (Some(a), _) => Ok(a.names().filter(|n| !n.ends_with('/')).map(str::to_string).collect()),
            (_, Some(f)) => {
                let mut names = Vec::new();
                walk(f, f, &mut names)?;
                Ok(names)
            }
            _ => Ok(Vec::new()),
        }
    }

    fn has(&self, name: &str) -> bool {
        match (&self.archive, &self.folder) {
            (Some(a), _) => a.names().any(|n| n == name),
            (_, Some(f)) => f.join(name).is_file(),
            _ => false,
        }
    }

    fn read(&self, name: &str) -> Result<Vec<u8>> {
        match (&self.archive, &self.folder) {
            (Some(a), _) => a.file(name),
            (_, Some(f)) => std::fs::read(f.join(name)).with_context(|| format!("{name} is not in the plugin")),
            _ => bail!("{name} is not in the plugin"),
        }
    }
}

/// Every file under `dir`, as paths relative to `root` with `/`.
fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) -> Result<()> {
    for entry in std::fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            walk(root, &path, out)?;
        } else {
            let rel = path.strip_prefix(root)?.to_string_lossy().replace('\\', "/");
            out.push(rel);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOML: &str = r#"
[plugin]
id = "tiny"
name = "Tiny"
version = "1.0.0"
api = 1
author = "Someone"
description = "A test."

[[effect]]
id = "invert"
name = "Invert"
shader = "video/invert.wgsl"
passes = ["fs_invert"]

[[effect.role]]
name = "studio.video-filter"
"#;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("aw-plugin-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn paths_stay_inside() {
        for good in ["plugin.toml", "video/a.wgsl", "native/windows-x64/x.exe"] {
            assert!(check_path(good).is_ok(), "{good}");
        }
        for bad in ["", "/etc", "a/../b", "a\\b", "C:/x", "a//b", "./a"] {
            assert!(check_path(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_signed_plugin_names_its_signer_and_a_changed_one_is_refused() {
        let dir = temp("signed");
        let shader: &[u8] = b"@fragment fn fs_invert(i: V) -> @location(0) vec4f { return take(i.uv); }";
        let plain = archive::zip(&[("plugin.toml", TOML.as_bytes()), ("video/invert.wgsl", shader)], true);
        let awp = dir.join("tiny.awp");
        // Not signed: it opens, and names nobody.
        std::fs::write(&awp, &plain).unwrap();
        assert_eq!(Plugin::open(&awp).unwrap().signer, None);
        // Signed: it names the key, however often it is signed again.
        let key = aw_social::crypto::KeyPair::new_signing().unwrap();
        let signed = sign::sign_archive(sign::sign_archive(plain, &key).unwrap(), &key).unwrap();
        std::fs::write(&awp, &signed).unwrap();
        let p = Plugin::open(&awp).unwrap();
        assert_eq!(p.signer, Some(sign::hex(&key.public())));
        // The same files unpacked to a folder hold the same signature.
        let folder = dir.join("tiny");
        std::fs::create_dir_all(folder.join("video")).unwrap();
        for name in ["plugin.toml", "video/invert.wgsl", sign::SIGNATURE] {
            std::fs::write(folder.join(name), p.read(name).unwrap()).unwrap();
        }
        assert_eq!(Plugin::open(&folder).unwrap().signer, p.signer);
        // A file changed, a file added, a file taken out: each is refused.
        let signature = p.read(sign::SIGNATURE).unwrap();
        let changed: &[u8] = b"@fragment fn fs_invert(i: V) -> @location(0) vec4f { return vec4f(1.0); }";
        for files in [
            vec![("plugin.toml", TOML.as_bytes()), ("video/invert.wgsl", changed), (sign::SIGNATURE, &signature[..])],
            vec![("plugin.toml", TOML.as_bytes()), ("video/invert.wgsl", shader), ("video/more.wgsl", shader), (sign::SIGNATURE, &signature[..])],
        ] {
            std::fs::write(&awp, archive::zip(&files, true)).unwrap();
            let refused = Plugin::open(&awp).unwrap_err();
            assert!(refused.reason.contains("changed after it was signed"), "{}", refused.reason);
        }
        // Another key's name on this signature does not hold either.
        let other = aw_social::crypto::KeyPair::new_signing().unwrap();
        let forged = String::from_utf8(signature.clone()).unwrap().replace(&sign::hex(&key.public()), &sign::hex(&other.public()));
        std::fs::write(&awp, archive::zip(&[("plugin.toml", TOML.as_bytes()), ("video/invert.wgsl", shader), (sign::SIGNATURE, forged.as_bytes())], true)).unwrap();
        assert!(Plugin::open(&awp).is_err());
    }

    #[test]
    fn an_archive_and_a_folder_open_alike() {
        let dir = temp("open");
        let awp = dir.join("tiny.awp");
        let shader = b"@fragment fn fs_invert(i: V) -> @location(0) vec4f { return take(i.uv); }";
        std::fs::write(&awp, archive::zip(&[("plugin.toml", TOML.as_bytes()), ("video/invert.wgsl", shader)], true)).unwrap();
        let p = Plugin::open(&awp).unwrap();
        assert_eq!(p.id(), "tiny");
        assert_eq!(p.kind, Kind::Archive);
        assert_eq!(p.read("video/invert.wgsl").unwrap(), shader);

        let folder = dir.join("tiny");
        std::fs::create_dir_all(folder.join("video")).unwrap();
        std::fs::write(folder.join("plugin.toml"), TOML).unwrap();
        std::fs::write(folder.join("video/invert.wgsl"), shader).unwrap();
        let f = Plugin::open(&folder).unwrap();
        assert_eq!(f.kind, Kind::Folder);
        let before = f.fingerprint.clone();
        std::fs::write(folder.join("video/invert.wgsl"), b"changed").unwrap();
        assert_ne!(Plugin::open(&folder).unwrap().fingerprint, before);

        // Credits need their license texts beside them.
        let credited = TOML.replace("description = \"A test.\"\n", "description = \"A test.\"\n\n[[plugin.credit]]\nname = \"serde\"\nurl = \"https://github.com/serde-rs/serde\"\nlicense = \"MIT OR Apache-2.0\"\n");
        std::fs::write(folder.join("plugin.toml"), &credited).unwrap();
        assert!(Plugin::open(&folder).unwrap_err().reason.contains(NOTICES));
        std::fs::write(folder.join(NOTICES), "serde: MIT").unwrap();
        assert_eq!(Plugin::open(&folder).unwrap().manifest.plugin.credit.len(), 1);

        // A file it names that is not there.
        std::fs::remove_file(folder.join("video/invert.wgsl")).unwrap();
        let refused = Plugin::open(&folder).unwrap_err();
        assert_eq!(refused.id.as_deref(), Some("tiny"));
        assert!(refused.reason.contains("invert.wgsl"), "{}", refused.reason);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn base64_matches_the_standard() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn a_widget_opens_with_its_glyphs_made_safe() {
        let dir = temp("widget");
        let folder = dir.join("ripple");
        std::fs::create_dir_all(folder.join("ui")).unwrap();
        std::fs::create_dir_all(folder.join("audio")).unwrap();
        std::fs::write(folder.join("plugin.toml"), manifest::tests::SHARE).unwrap();
        std::fs::write(folder.join("audio/ripple.wasm"), b"\0asm").unwrap();
        let layout = "[[mode]]\nid = \"full\"\nroot = \"main\"\n\n[[element]]\nid = \"main\"\nkind = \"row\"\n\n[[element]]\nid = \"play\"\nkind = \"button\"\nin = \"main\"\nglyph = \"ui/play.svg\"\nlabel = \"Play\"\naction = \"play\"\nenabled = \"{grant.seek}\"\n";
        std::fs::write(folder.join("ui/now-playing.toml"), layout).unwrap();
        std::fs::write(folder.join("ui/play.svg"), r##"<svg viewBox="0 0 24 24"><path d="M8 5v14l11-7z" fill="#fff"/></svg>"##).unwrap();
        let p = Plugin::open(&folder).unwrap();
        let w = p.widget("now-playing").unwrap();
        assert!(w.glyphs["ui/play.svg"].contains("currentColor"));
        assert!(p.widget("music").is_err());
        // A glyph with a script in it refuses the whole plugin.
        std::fs::write(folder.join("ui/play.svg"), r#"<svg viewBox="0 0 1 1"><script/></svg>"#).unwrap();
        let refused = Plugin::open(&folder).unwrap_err();
        assert!(refused.reason.contains("script"), "{}", refused.reason);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn programs_are_unpacked_once_per_version() {
        let dir = temp("native");
        let toml = format!(
            "{TOML}\n[check]\n{p} = \"native/{p}/check.exe\"\n\n[permissions]\nnative_code = true\n",
            p = platform()
        );
        let awp = dir.join("tiny.awp");
        let program = format!("native/{}/check.exe", platform());
        let lib = format!("native/{}/lib/helper.dll", platform());
        std::fs::write(
            &awp,
            archive::zip(
                &[
                    ("plugin.toml", toml.as_bytes()),
                    ("video/invert.wgsl", b"x"),
                    (&program, b"MZ"),
                    (&lib, b"dll"),
                    ("native/other-os/x", b"not this one"),
                ],
                false,
            ),
        )
        .unwrap();
        let p = Plugin::open(&awp).unwrap();
        let cache = dir.join("cache");
        let exe = p.program(&cache, &program).unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), b"MZ");
        assert!(exe.parent().unwrap().join("lib/helper.dll").is_file());
        assert!(p.program(&cache, "native/other-os/x").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
