//! `plugin.toml`: what a plugin is, what it adds (its parts), the variables the user can
//! set, the program that checks its dependencies, and the dependencies themselves.
//!
//! Unknown tables and fields are refused rather than ignored, so a typo is an error the
//! author sees, not a part that silently does nothing.

use std::collections::{BTreeMap, HashSet};

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

use crate::{API, PLATFORMS, check_path};

/// A filter (an effect or a suppressor) has at most this many settings: a shader gets them
/// as three `vec4f`s, `d.p0` to `d.p2`.
pub const MOST_FILTER: usize = 12;
/// The plugin's own settings, at most: a shader gets them as two `vec4f`s, `plugin.v0`
/// and `plugin.v1`.
pub const MOST_PLUGIN: usize = 8;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub plugin: About,
    #[serde(default)]
    pub effect: Vec<EffectPart>,
    #[serde(default)]
    pub suppressor: Vec<SuppressorPart>,
    #[serde(default)]
    pub widget: Vec<WidgetPart>,
    #[serde(default)]
    pub share: Vec<SharePart>,
    #[serde(default)]
    pub controller: Vec<ControllerPart>,
    #[serde(default)]
    pub encoder: Vec<EncoderPart>,
    /// Decoders: a program for each, as an encoder has (`crate::decoder` has what is
    /// said to one).
    #[serde(default)]
    pub decoder: Vec<EncoderPart>,
    #[serde(default)]
    pub automation: Vec<AutomationPart>,
    #[serde(default)]
    pub source: Vec<SourcePart>,
    #[serde(default)]
    pub game: Vec<GamePart>,
    /// The program that checks the dependencies, for each platform it is built for.
    #[serde(default)]
    pub check: BTreeMap<String, String>,
    #[serde(default)]
    pub permissions: Permissions,
    #[serde(default)]
    pub dependency: Vec<Dependency>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct About {
    pub id: String,
    pub name: String,
    pub version: String,
    pub api: u32,
    pub author: String,
    pub description: String,
    /// Where the plugin's maker has it for download (an https link): what someone who
    /// lacks it is pointed to. Not asked for yet; it will be.
    #[serde(default)]
    pub page: Option<String>,
    /// The plugin's own settings (`[[plugin.setting]]`): one value each for the whole
    /// plugin, set in its window only. A filter's settings are the filter's.
    #[serde(default)]
    pub setting: Vec<Setting>,
    /// Lists the user fills in, in the plugin's window (`[[plugin.list]]`).
    #[serde(default)]
    pub list: Vec<crate::list::List>,
    /// Who and what the plugin must credit (`[[plugin.credit]]`): the code bases it uses
    /// whose licenses ask for it, shown under its description.
    #[serde(default)]
    pub credit: Vec<Credit>,
}

/// One credit: a name, where it links to, and the license that asks for it.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Credit {
    pub name: String,
    /// The code base's repository, or the company's site.
    pub url: String,
    /// The license (an SPDX expression, as the code base gives it) that asks for credit.
    pub license: String,
}

/// Licenses that never ask to be credited: a credit for code under one of them (or under
/// a choice that includes one) is not required, so it is refused.
const NO_CREDIT: [&str; 6] = ["0BSD", "Unlicense", "CC0-1.0", "MIT-0", "WTFPL", "BlueOak-1.0.0"];

/// Whether code under `license` (an SPDX expression) can be used without crediting it:
/// one of its alternatives is made only of licenses that never ask for credit.
pub fn credit_free(license: &str) -> bool {
    let flat = license.replace(['(', ')'], " ");
    flat.split(" OR ").any(|choice| {
        let terms: Vec<&str> = choice.split(" AND ").map(str::trim).filter(|x| !x.is_empty()).collect();
        !terms.is_empty() && terms.iter().all(|t| NO_CREDIT.iter().any(|f| f.eq_ignore_ascii_case(t)))
    })
}

/// Just enough of `plugin.toml` to name a plugin made for another version of the format,
/// whose other tables may not read.
#[derive(Debug, Clone, Deserialize)]
pub struct Head {
    pub plugin: HeadAbout,
}

#[derive(Debug, Clone, Deserialize)]
pub struct HeadAbout {
    pub id: Option<String>,
    pub name: Option<String>,
    pub api: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SettingKind {
    Slider,
    Switch,
    Choice,
    /// A color, as the number `0xRRGGBB` (which a 32-bit float holds exactly).
    Color,
}

/// The largest color: white.
pub const WHITE: f32 = 16_777_215.0;

/// One variable the user can set.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Setting {
    pub key: String,
    pub name: String,
    pub kind: SettingKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub choices: Option<Vec<String>>,
    /// One sentence shown under it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub about: Option<String>,
    /// A widget's setting that is about one place it is drawn: offered only there (the
    /// Studio's Widget entry lists the ones for the Studio, and none for the chat).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<Place>,
    pub default: f32,
}

/// Where a widget is drawn (`{place.chat}`, `{place.studio}` in its layout).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Place {
    Chat,
    Studio,
}

impl Setting {
    /// `value` made one this setting can hold: within a slider's ends, 0 or 1 for a
    /// switch, a choice that is there. Anything else (or not a number) is the default.
    pub fn fit(&self, value: f32) -> f32 {
        if !value.is_finite() {
            return self.default;
        }
        match self.kind {
            SettingKind::Slider => value.clamp(self.min.unwrap_or(0.0), self.max.unwrap_or(1.0)),
            SettingKind::Switch => {
                if value >= 0.5 {
                    1.0
                } else {
                    0.0
                }
            }
            SettingKind::Choice => {
                let last = self.choices.as_ref().map_or(0, |c| c.len().saturating_sub(1)) as f32;
                value.round().clamp(0.0, last)
            }
            SettingKind::Color => value.round().clamp(0.0, WHITE),
        }
    }

    /// The least and the most it can be.
    pub fn range(&self) -> (f32, f32) {
        match self.kind {
            SettingKind::Slider => (self.min.unwrap_or(0.0), self.max.unwrap_or(1.0)),
            SettingKind::Switch => (0.0, 1.0),
            SettingKind::Choice => (0.0, self.choices.as_ref().map_or(0, |c| c.len().saturating_sub(1)) as f32),
            SettingKind::Color => (0.0, WHITE),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EffectPart {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub about: Option<String>,
    /// Where the app uses it (`[[effect.role]]`).
    #[serde(default)]
    pub role: Vec<Role>,
    #[serde(default)]
    pub shader: Option<String>,
    #[serde(default)]
    pub passes: Option<Vec<String>>,
    #[serde(default)]
    pub history: Option<bool>,
    /// The program for each platform it is built for.
    #[serde(default)]
    pub helper: Option<BTreeMap<String, String>>,
    #[serde(default)]
    pub setting: Vec<Setting>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SuppressorPart {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub about: Option<String>,
    /// Where the app uses it (`[[suppressor.role]]`).
    #[serde(default)]
    pub role: Vec<Role>,
    pub module: String,
    #[serde(default)]
    pub setting: Vec<Setting>,
}

/// A widget: a small dashboard the app draws from the plugin's layout (`layout`), over the
/// chat or as a Studio layer, filled with the state its plugin's module sends.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WidgetPart {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub about: Option<String>,
    /// Where the app uses it (`[[widget.role]]`).
    #[serde(default)]
    pub role: Vec<Role>,
    /// Its layout, a TOML file under `ui/` ([`crate::layout`]).
    pub layout: String,
    #[serde(default)]
    pub setting: Vec<Setting>,
}

/// A share: a program's sound shared the way the app shares any program's, with details
/// and controls beside it that the plugin's module makes and reads, sent as the plugin's
/// own packets to the same plugin on the others' PCs.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SharePart {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub about: Option<String>,
    /// Where the app uses it (`[[share.role]]`).
    #[serde(default)]
    pub role: Vec<Role>,
    /// The module (WebAssembly) that makes and reads its packets.
    pub module: String,
    /// The program whose sound is shared, by its file name (`Ripple.exe`).
    pub program: String,
    /// The widget part its module fills, if any.
    #[serde(default)]
    pub widget: Option<String>,
    /// The program sends its own sound on a pipe on this PC: the app takes it from there
    /// rather than capturing the program, wherever its sound is used.
    #[serde(default)]
    pub audio: Option<ShareAudio>,
    /// What the sharer can let others do (`[[share.grant]]`).
    #[serde(default)]
    pub grant: Vec<Grant>,
    /// The packets it sends (`[[share.packet]]`); the app carries nothing else for it.
    #[serde(default)]
    pub packet: Vec<Packet>,
    #[serde(default)]
    pub setting: Vec<Setting>,
}

/// An encoder: a native program that encodes the pictures the app lends it, in place of
/// the system's own encoder (`crate::encoder` has what is said to it). It exists only on
/// the systems it has a program for.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EncoderPart {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub about: Option<String>,
    /// Where the app uses it (`[[encoder.role]]`).
    #[serde(default)]
    pub role: Vec<Role>,
    /// The program for each platform it is built for.
    pub program: BTreeMap<String, String>,
    #[serde(default)]
    pub setting: Vec<Setting>,
}

/// A controller maker: a native program that makes game controllers on this PC as the app
/// asks for them (`crate::controller` has what is said to it). It exists only on the
/// systems it has a program for.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControllerPart {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub about: Option<String>,
    /// Where the app uses it (`[[controller.role]]`).
    #[serde(default)]
    pub role: Vec<Role>,
    /// The program for each platform it is built for.
    pub program: BTreeMap<String, String>,
    #[serde(default)]
    pub setting: Vec<Setting>,
}

/// A game: a page of the plugin's own (HTML, scripts, styles and pictures under `games/`)
/// that the people of a call play or work in together. The app shows it in a frame that
/// can reach nothing but the app's few messages, and carries its packets between the
/// people in it; what the page does with them is the plugin's business.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GamePart {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub about: Option<String>,
    /// Where the app uses it (`[[game.role]]`).
    #[serde(default)]
    pub role: Vec<Role>,
    /// The page, an `.html` file under `games/`.
    pub page: String,
    /// Its glyph on its card, an `.svg` file under `games/`, made safe as a widget's are.
    #[serde(default)]
    pub glyph: Option<String>,
    /// How many people can be in it at once, the host included (1 to 64; 16 unless said).
    #[serde(default)]
    pub most: Option<u32>,
    #[serde(default)]
    pub setting: Vec<Setting>,
}

impl GamePart {
    pub fn most(&self) -> u32 {
        self.most.unwrap_or(16)
    }
}

/// An automation: a WebAssembly module that is told what happens on the stream (with the
/// `stream_events` permission) and may ask the app to act: to send a chat message
/// (`chat_send`) or to change something in the Studio (`studio_control`). It runs in the
/// back end, the same on every system, and has no network and no files. `crate::automation`
/// has what is said to it and what it may answer.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AutomationPart {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub about: Option<String>,
    /// Where the app uses it (`[[automation.role]]`).
    #[serde(default)]
    pub role: Vec<Role>,
    pub module: String,
    #[serde(default)]
    pub setting: Vec<Setting>,
}

/// A source: a picture of the plugin's own for the Studio, drawn by its helper (a native
/// program, as for a helper effect) on pictures the canvas shares with it on the graphics
/// card. It is a layer of a scene like any other source: moved, sized, given effects. The
/// helper draws with see-through parts where it likes; its colors come multiplied by its
/// alpha, as the systems' own drawing makes them.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourcePart {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub about: Option<String>,
    /// Where the app uses it (`[[source.role]]`).
    #[serde(default)]
    pub role: Vec<Role>,
    /// The program for each platform it is built for.
    pub helper: BTreeMap<String, String>,
    /// How large its picture is, in pixels; left out: as large as the Studio's canvas.
    #[serde(default)]
    pub size: Option<[u32; 2]>,
    #[serde(default)]
    pub setting: Vec<Setting>,
    /// Text the user can set (`[[source.text]]`): one value each for the part, wherever
    /// it is a layer, set in the plugin's window.
    #[serde(default)]
    pub text: Vec<Text>,
}

/// A line of text the user can set for a part.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Text {
    pub key: String,
    pub name: String,
    /// Its longest, in characters (60 unless said, 200 at most).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub most: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub about: Option<String>,
    #[serde(default)]
    pub default: String,
}

/// A part has at most this many texts, each at most this long.
pub const MOST_TEXTS: usize = 4;
pub const MOST_TEXT: usize = 200;
/// A source's picture is at least and at most this large a side.
pub const SOURCE_SIDE: std::ops::RangeInclusive<u32> = 16..=3840;

impl Text {
    pub fn longest(&self) -> usize {
        self.most.unwrap_or(60).min(MOST_TEXT)
    }

    /// `value` made one line no longer than it may be.
    pub fn fit(&self, value: &str) -> String {
        value.chars().filter(|c| !c.is_control()).take(self.longest()).collect()
    }
}

/// Where a share's program sends its own sound: `\\.\pipe\<pipe>`, as interleaved stereo
/// 32-bit floats, little-endian, at 48 kHz, and nothing else.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShareAudio {
    pub pipe: String,
}

/// A pipe's name: 1 to 64 of `A-Z a-z 0-9 . _ -`.
fn pipe_name(p: &str) -> bool {
    !p.is_empty() && p.len() <= 64 && p.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

/// Something the sharer lets other people do, in the plugin's words.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Grant {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Sender {
    /// The sharer sends it to everyone listening.
    Host,
    /// Someone listening sends it to the sharer.
    Listener,
}

/// One packet a share sends: the app carries it, checks its size, its rate and whether
/// the sender may, and never reads it.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Packet {
    pub name: String,
    pub from: Sender,
    /// Its largest size in bytes.
    pub size: u32,
    /// The grant a listener needs to send it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needs: Option<String>,
}

/// A packet is at most this large.
pub const MOST_PACKET: u32 = 65536;

/// One place a part is used: a role the app offers, and, where the role takes them, the
/// kinds of source it is offered for.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Role {
    pub name: String,
    /// Which kinds of source it is offered for; None: every kind the role has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sources: Option<Vec<String>>,
}

impl Role {
    /// Whether it is offered for a source of `kind`.
    pub fn offered_for(&self, kind: &str) -> bool {
        self.sources.as_ref().is_none_or(|s| s.iter().any(|x| x == kind))
    }
}

/// A role the app offers: a place a plugin's part can be used, the kind of part that can
/// fill it, and the kinds of source it can be limited to.
pub struct RoleSpec {
    pub name: &'static str,
    pub kind: &'static str,
    pub sources: &'static [&'static str],
}

/// Every role this app offers. The app knows these places, never a plugin.
pub const ROLES: [RoleSpec; 14] = [
    // A filter in the Studio's Effects window for a video source, drawn on the canvas.
    RoleSpec { name: "studio.video-filter", kind: "effect", sources: &["camera", "display", "window", "external"] },
    // A filter in the Studio's Effects window for an audio source, run on its sound.
    RoleSpec { name: "studio.audio-filter", kind: "suppressor", sources: &["input", "app", "desktop"] },
    // In place of the built-in noise suppression on the voice microphone: calls, the mic
    // test and voice memos.
    RoleSpec { name: "voice.noise-suppressor", kind: "suppressor", sources: &[] },
    // Floating over the chat panel while a share that fills it is on in the call.
    RoleSpec { name: "chat.widget", kind: "widget", sources: &[] },
    // A layer in the Studio: the widget drawn as a picture.
    RoleSpec { name: "studio.video-source", kind: "widget", sources: &[] },
    // In a call's audio share picker: the program's sound as the shared audio track, with
    // the plugin's packets beside it.
    RoleSpec { name: "voice.shared-audio", kind: "share", sources: &[] },
    // In the Studio's Add Source, among the audio sources: the program's sound.
    RoleSpec { name: "studio.audio-source", kind: "share", sources: &[] },
    // In a game share: the controllers the people playing are on the host's PC.
    RoleSpec { name: "game.controller", kind: "controller", sources: &[] },
    // In the game share window's Games tab: a game of the plugin's own that the people of
    // the call open together.
    RoleSpec { name: "game.app", kind: "game", sources: &[] },
    // Wherever the app encodes H.264 on a graphics card (a share in a call, a game share,
    // the Studio's stream, recording and preview): in place of the system's encoder for
    // that card, when the part's program takes the card.
    RoleSpec { name: "video.h264-encoder", kind: "encoder", sources: &[] },
    // HEVC, which the app has no encoder of its own for: offered as a recording's codec
    // and for shares while such a part is on and can work here.
    RoleSpec { name: "video.hevc-encoder", kind: "encoder", sources: &[] },
    // HEVC that comes in (a share in a call, a clip in a chat), decoded on a graphics
    // card: the player the app's page has shows none. Without such a part on, a share is
    // asked for in H.264 and an HEVC clip is only saved.
    RoleSpec { name: "video.hevc-decoder", kind: "decoder", sources: &[] },
    // Beside the Studio while it is open or a stream is sent: told what happens on the
    // stream, and able to ask for what its permissions allow.
    RoleSpec { name: "studio.automation", kind: "automation", sources: &[] },
    // A layer in the Studio: a picture the part's helper draws. The same place a widget
    // can take, for a part of another kind.
    RoleSpec { name: "studio.video-source", kind: "source", sources: &[] },
];

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Permissions {
    #[serde(default)]
    pub native_code: bool,
    /// A link to a program on this PC, which the app opens for a share's module.
    #[serde(default)]
    pub local_app: Option<LocalApp>,
    /// Its automations and its helper are told the stream's chat and events (who wrote
    /// what, who subscribed, who gave what) and its running totals, from the services
    /// the user is signed in to.
    #[serde(default)]
    pub stream_events: bool,
    /// Its automations may send chat messages as the user, on those services.
    #[serde(default)]
    pub chat_send: bool,
    /// Its automations may show, hide and switch things in the Studio.
    #[serde(default)]
    pub studio_control: bool,
}

impl Permissions {
    /// What the plugin is allowed, in the words the Plugins page shows.
    pub fn in_words(&self) -> Vec<&'static str> {
        let mut words = Vec::new();
        if self.native_code {
            words.push("Runs a program of its own on this PC");
        }
        if self.local_app.is_some() {
            words.push("Talks to another program on this PC");
        }
        if self.stream_events {
            words.push("Sees your stream's chat and events");
        }
        if self.chat_send {
            words.push("Sends chat messages as you");
        }
        if self.studio_control {
            words.push("Shows, hides and switches things in your Studio");
        }
        words
    }
}

/// A program on this PC the app links a share's module to: a named pipe on Windows
/// (`\\.\pipe\<pipe>`). Never anything over the network.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalApp {
    pub pipe: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DependencyKind {
    Software,
    Hardware,
    System,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Dependency {
    pub id: String,
    pub name: String,
    pub kind: DependencyKind,
    /// The parts that need it; None: the whole plugin.
    #[serde(default)]
    pub parts: Option<Vec<String>>,
    /// Where it is needed; None: everywhere.
    #[serde(default)]
    pub platforms: Option<Vec<String>>,
    #[serde(default)]
    pub page: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub download: Vec<Download>,
}

impl Dependency {
    pub fn needed_on(&self, platform: &str) -> bool {
        self.platforms.as_ref().is_none_or(|p| p.iter().any(|x| x == platform))
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Download {
    pub label: String,
    pub url: String,
}

/// One part, whichever kind it is.
pub struct PartRef<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub about: Option<&'a str>,
    pub kind: &'static str,
    pub settings: &'a [Setting],
    pub roles: &'a [Role],
}

impl Manifest {
    pub fn parse(text: &str) -> Result<Manifest> {
        let manifest: Manifest = toml::from_str(text).map_err(|e| anyhow::anyhow!("plugin.toml: {}", e.message()))?;
        manifest.validate()?;
        Ok(manifest)
    }

    pub fn parts(&self) -> Vec<PartRef<'_>> {
        let effects = self.effect.iter().map(|e| PartRef {
            id: &e.id,
            name: &e.name,
            about: e.about.as_deref(),
            kind: "effect",
            settings: &e.setting,
            roles: &e.role,
        });
        let suppressors = self.suppressor.iter().map(|s| PartRef {
            id: &s.id,
            name: &s.name,
            about: s.about.as_deref(),
            kind: "suppressor",
            settings: &s.setting,
            roles: &s.role,
        });
        let widgets = self.widget.iter().map(|w| PartRef {
            id: &w.id,
            name: &w.name,
            about: w.about.as_deref(),
            kind: "widget",
            settings: &w.setting,
            roles: &w.role,
        });
        let shares = self.share.iter().map(|s| PartRef {
            id: &s.id,
            name: &s.name,
            about: s.about.as_deref(),
            kind: "share",
            settings: &s.setting,
            roles: &s.role,
        });
        let controllers = self.controller.iter().map(|c| PartRef {
            id: &c.id,
            name: &c.name,
            about: c.about.as_deref(),
            kind: "controller",
            settings: &c.setting,
            roles: &c.role,
        });
        let encoders = self.encoder.iter().map(|e| PartRef {
            id: &e.id,
            name: &e.name,
            about: e.about.as_deref(),
            kind: "encoder",
            settings: &e.setting,
            roles: &e.role,
        });
        let decoders = self.decoder.iter().map(|e| PartRef {
            id: &e.id,
            name: &e.name,
            about: e.about.as_deref(),
            kind: "decoder",
            settings: &e.setting,
            roles: &e.role,
        });
        let automations = self.automation.iter().map(|a| PartRef {
            id: &a.id,
            name: &a.name,
            about: a.about.as_deref(),
            kind: "automation",
            settings: &a.setting,
            roles: &a.role,
        });
        let sources = self.source.iter().map(|s| PartRef {
            id: &s.id,
            name: &s.name,
            about: s.about.as_deref(),
            kind: "source",
            settings: &s.setting,
            roles: &s.role,
        });
        let games = self.game.iter().map(|g| PartRef {
            id: &g.id,
            name: &g.name,
            about: g.about.as_deref(),
            kind: "game",
            settings: &g.setting,
            roles: &g.role,
        });
        effects.chain(suppressors).chain(widgets).chain(shares).chain(controllers).chain(encoders).chain(decoders).chain(automations).chain(sources).chain(games).collect()
    }

    /// What a widget's layout may refer to: the widget's settings, and the grants of the
    /// shares that fill it.
    pub fn layout_names<'a>(&'a self, widget: &'a WidgetPart) -> crate::layout::Names<'a> {
        crate::layout::Names {
            settings: widget.setting.iter().map(|s| s.key.as_str()).collect(),
            switches: widget.setting.iter().filter(|s| s.kind == SettingKind::Switch).map(|s| s.key.as_str()).collect(),
            grants: self
                .share
                .iter()
                .filter(|s| s.widget.as_deref() == Some(widget.id.as_str()))
                .flat_map(|s| s.grant.iter().map(|g| g.id.as_str()))
                .collect(),
        }
    }

    /// The parts that exist on `platform`: a helper part and a controller maker only where
    /// they have a program.
    pub fn parts_on(&self, platform: &str) -> Vec<PartRef<'_>> {
        let missing: HashSet<&str> = self
            .effect
            .iter()
            .filter(|e| e.helper.as_ref().is_some_and(|h| !h.contains_key(platform)))
            .map(|e| e.id.as_str())
            .chain(self.controller.iter().filter(|c| !c.program.contains_key(platform)).map(|c| c.id.as_str()))
            .chain(self.encoder.iter().chain(&self.decoder).filter(|e| !e.program.contains_key(platform)).map(|e| e.id.as_str()))
            .chain(self.source.iter().filter(|s| !s.helper.contains_key(platform)).map(|s| s.id.as_str()))
            .collect();
        self.parts().into_iter().filter(|p| !missing.contains(p.id)).collect()
    }

    /// The dependencies needed on `platform`, by the parts that exist there.
    pub fn dependencies_on(&self, platform: &str) -> Vec<&Dependency> {
        let parts: HashSet<&str> = self.parts_on(platform).iter().map(|p| p.id).collect();
        self.dependency
            .iter()
            .filter(|d| d.needed_on(platform))
            .filter(|d| d.parts.as_ref().is_none_or(|ps| ps.iter().any(|p| parts.contains(p.as_str()))))
            .collect()
    }

    fn validate(&self) -> Result<()> {
        let p = &self.plugin;
        if p.api != API {
            bail!("it is made for version {} of the plugin format; this Anchor Watch reads version {API}", p.api);
        }
        check_id(&p.id, "The plugin's id")?;
        let parts: Vec<_> = p.version.split('.').collect();
        if parts.len() != 3 || parts.iter().any(|n| n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit())) {
            bail!("its version is {:?}, not major.minor.patch", p.version);
        }
        for (what, text) in [("name", &p.name), ("author", &p.author), ("description", &p.description)] {
            if text.trim().is_empty() {
                bail!("it has no {what}");
            }
        }
        if let Some(page) = &p.page
            && (!page.starts_with("https://") || page.len() < 12 || page.len() > 300 || page.contains(char::is_whitespace))
        {
            bail!("its download page is {page:?}, which is not an https link");
        }
        let mut credited = HashSet::new();
        for c in &p.credit {
            let name = c.name.trim();
            if name.is_empty() || name.chars().count() > 60 || name.contains('·') {
                bail!("a credit's name is empty, longer than 60 characters, or has a dot in it: {:?}", c.name);
            }
            if !credited.insert(name.to_lowercase()) {
                bail!("{name} is credited twice");
            }
            if !c.url.starts_with("https://") || c.url.len() < 12 || c.url.contains(char::is_whitespace) {
                bail!("the credit {name} links to {:?}, which is not an https link", c.url);
            }
            if c.license.trim().is_empty() {
                bail!("the credit {name} does not say which license asks for it");
            }
            if credit_free(&c.license) {
                bail!("the credit {name} is under {}, which does not ask to be credited: credit only what a license requires", c.license);
            }
        }
        settings(&p.setting, "the plugin")?;
        if p.setting.iter().any(|s| s.place.is_some()) {
            bail!("the plugin's own settings are the same everywhere: only a widget's settings have a place");
        }
        if p.setting.len() > MOST_PLUGIN {
            bail!("it has more than {MOST_PLUGIN} settings of its own");
        }
        crate::list::check(&p.list)?;
        if self.parts().is_empty() {
            bail!("it adds nothing: it has no parts");
        }
        let mut ids = HashSet::new();
        for part in self.parts() {
            check_id(part.id, "A part's id")?;
            if !ids.insert(part.id) {
                bail!("two parts have the id {}", part.id);
            }
            settings(part.settings, part.id)?;
            if part.kind != "widget" && part.settings.iter().any(|s| s.place.is_some()) {
                bail!("{}: only a widget's settings have a place", part.id);
            }
            if part.settings.len() > MOST_FILTER {
                bail!("{} has more than {MOST_FILTER} settings", part.id);
            }
            roles(part.id, part.kind, part.roles)?;
        }
        let mut native = false;
        for e in &self.effect {
            match (&e.shader, &e.helper) {
                (Some(shader), None) => {
                    check_path(shader)?;
                    let passes = e.passes.as_deref().unwrap_or_default();
                    if passes.is_empty() {
                        bail!("{} has a shader but no passes", e.id);
                    }
                    if let Some(bad) = passes.iter().find(|x| !is_name(x)) {
                        bail!("{}: {bad:?} is not a shader function's name", e.id);
                    }
                }
                (None, Some(helper)) => {
                    if e.passes.is_some() || e.history.is_some() {
                        bail!("{} has a helper, so it has no passes and no history", e.id);
                    }
                    if helper.is_empty() {
                        bail!("{} names no program for its helper", e.id);
                    }
                    for (platform, path) in helper {
                        native_path(platform, path)?;
                    }
                    native = true;
                }
                (Some(_), Some(_)) => bail!("{} has both a shader and a helper", e.id),
                (None, None) => bail!("{} has neither a shader nor a helper", e.id),
            }
        }
        for c in &self.controller {
            if c.program.is_empty() {
                bail!("{} names no program", c.id);
            }
            for (platform, path) in &c.program {
                native_path(platform, path)?;
            }
            native = true;
        }
        for e in self.encoder.iter().chain(&self.decoder) {
            if e.program.is_empty() {
                bail!("{} names no program", e.id);
            }
            for (platform, path) in &e.program {
                native_path(platform, path)?;
            }
            native = true;
        }
        for s in &self.suppressor {
            check_path(&s.module)?;
        }
        for g in &self.game {
            check_path(&g.page)?;
            if !g.page.starts_with("games/") || !g.page.ends_with(".html") {
                bail!("{}'s page {} is not an .html file under games/", g.id, g.page);
            }
            if let Some(glyph) = &g.glyph {
                check_path(glyph)?;
                if !glyph.starts_with("games/") || !glyph.ends_with(".svg") {
                    bail!("{}'s glyph {glyph} is not an .svg file under games/", g.id);
                }
            }
            if g.most.is_some_and(|m| !(1..=64).contains(&m)) {
                bail!("{} takes 1 to 64 people at most", g.id);
            }
            if !g.setting.is_empty() {
                bail!("{}: a game has no settings of the app's yet; its page keeps its own", g.id);
            }
        }
        for a in &self.automation {
            check_path(&a.module)?;
        }
        for s in &self.source {
            if s.helper.is_empty() {
                bail!("{} names no program for its helper", s.id);
            }
            for (platform, path) in &s.helper {
                native_path(platform, path)?;
            }
            native = true;
            if let Some([w, h]) = s.size
                && !(SOURCE_SIDE.contains(&w) && SOURCE_SIDE.contains(&h))
            {
                bail!("{}'s picture is {w} by {h}, outside {} to {} a side", s.id, SOURCE_SIDE.start(), SOURCE_SIDE.end());
            }
            if s.text.len() > MOST_TEXTS {
                bail!("{} has more than {MOST_TEXTS} texts", s.id);
            }
            let mut keys: HashSet<&str> = s.setting.iter().map(|x| x.key.as_str()).collect();
            for t in &s.text {
                let key_ok = !t.key.is_empty() && t.key.len() <= 32 && t.key.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
                if !key_ok {
                    bail!("{}: the text key {:?} is not a-z, 0-9 and _", s.id, t.key);
                }
                if !keys.insert(t.key.as_str()) {
                    bail!("{} has two settings or texts with the key {}", s.id, t.key);
                }
                if t.name.trim().is_empty() {
                    bail!("{}: the text {} has no name", s.id, t.key);
                }
                if t.most.is_some_and(|m| m == 0 || m > MOST_TEXT) {
                    bail!("{}: the text {} takes 1 to {MOST_TEXT} characters at most", s.id, t.key);
                }
                if t.default.chars().count() > t.longest() || t.default.chars().any(char::is_control) {
                    bail!("{}: the text {} starts with more than it takes, or with a line break", s.id, t.key);
                }
            }
        }
        // One plugin has one helper program a system, whichever parts it serves.
        for platform in PLATFORMS {
            let programs: HashSet<&str> = self
                .effect
                .iter()
                .filter_map(|e| e.helper.as_ref()?.get(platform))
                .chain(self.source.iter().filter_map(|s| s.helper.get(platform)))
                .map(String::as_str)
                .collect();
            if programs.len() > 1 {
                bail!("its parts name {} different helper programs for {platform}: a plugin has one", programs.len());
            }
        }
        // These are what an automation is given and allowed: asking for one with no
        // automation to use it is asking for nothing.
        let asks = &self.permissions;
        if (asks.chat_send || asks.studio_control) && self.automation.is_empty() {
            bail!("it asks for chat_send or studio_control but has no automation part to use them");
        }
        if asks.stream_events && self.automation.is_empty() && self.source.is_empty() {
            bail!("it asks for stream_events but has no automation or source part to be told them");
        }
        // A list is handed to the plugin's automations; nothing else reads one.
        if !p.list.is_empty() && self.automation.is_empty() {
            bail!("it has a list but no automation part to read it");
        }
        for w in &self.widget {
            check_path(&w.layout)?;
            if !w.layout.starts_with("ui/") || !w.layout.ends_with(".toml") {
                bail!("{}'s layout {} is not a .toml file under ui/", w.id, w.layout);
            }
        }
        for s in &self.share {
            check_path(&s.module)?;
            let p = &s.program;
            if p.is_empty() || p.len() > 64 || p.contains(['/', '\\', ':']) || p.chars().any(char::is_control) || p.trim() != p {
                bail!("{}'s program {p:?} is not a program's file name", s.id);
            }
            if let Some(w) = &s.widget {
                if !self.widget.iter().any(|x| &x.id == w) {
                    bail!("{} fills the widget {w}, which is not a widget part of this plugin", s.id);
                }
            }
            if let Some(a) = &s.audio {
                if !pipe_name(&a.pipe) {
                    bail!("{}'s audio pipe {:?} is not 1 to 64 of A-Z, a-z, 0-9, ., _ and -", s.id, a.pipe);
                }
                if self.permissions.local_app.is_none() {
                    bail!("{} takes its program's sound from a pipe, which needs the local_app permission", s.id);
                }
            }
            let mut grants = HashSet::new();
            for g in &s.grant {
                if g.id.is_empty() || g.id.len() > 24 || !g.id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_') {
                    bail!("{}: the grant id {:?} is not 1 to 24 of a-z, 0-9 and _", s.id, g.id);
                }
                if !grants.insert(g.id.as_str()) {
                    bail!("{} has two grants with the id {}", s.id, g.id);
                }
                if g.name.trim().is_empty() || g.name.chars().count() > 40 {
                    bail!("{}: the grant {} has no name, or one longer than 40 characters", s.id, g.id);
                }
            }
            let mut packets = HashSet::new();
            for x in &s.packet {
                if x.name.is_empty() || x.name.len() > 24 || !x.name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_') {
                    bail!("{}: the packet name {:?} is not 1 to 24 of a-z, 0-9 and _", s.id, x.name);
                }
                if !packets.insert(x.name.as_str()) {
                    bail!("{} has two packets named {}", s.id, x.name);
                }
                if x.size == 0 || x.size > MOST_PACKET {
                    bail!("{}: the packet {} is {} bytes at most, outside 1 to {MOST_PACKET}", s.id, x.name, x.size);
                }
                match (&x.needs, x.from) {
                    (Some(_), Sender::Host) => bail!("{}: the packet {} comes from the sharer, who needs no grant", s.id, x.name),
                    (Some(n), Sender::Listener) if !grants.contains(n.as_str()) => {
                        bail!("{}: the packet {} needs the grant {n}, which {} does not have", s.id, x.name, s.id)
                    }
                    _ => {}
                }
            }
        }
        if let Some(app) = &self.permissions.local_app {
            let p = &app.pipe;
            if !pipe_name(p) {
                bail!("local_app's pipe {p:?} is not 1 to 64 of A-Z, a-z, 0-9, ., _ and -");
            }
            if self.share.is_empty() {
                bail!("it asks for local_app but has no share part whose module would use it");
            }
        }
        for (platform, path) in &self.check {
            native_path(platform, path)?;
            native = true;
        }
        if native && !self.permissions.native_code {
            bail!("it runs programs of its own (a helper, a controller maker, an encoder, a decoder or a check) but does not ask for native_code");
        }
        let mut deps = HashSet::new();
        for d in &self.dependency {
            check_id(&d.id, "A dependency's id")?;
            if !deps.insert(d.id.as_str()) {
                bail!("two dependencies have the id {}", d.id);
            }
            if let Some(bad) = d.parts.iter().flatten().find(|x| !ids.contains(x.as_str())) {
                bail!("the dependency {} names a part {bad} that is not there", d.id);
            }
            if let Some(bad) = d.platforms.iter().flatten().find(|x| !PLATFORMS.contains(&x.as_str())) {
                bail!("the dependency {} names a platform {bad} that is not one of {PLATFORMS:?}", d.id);
            }
            if d.kind == DependencyKind::Software && d.page.is_none() && d.download.is_empty() {
                bail!("the dependency {} is software but has no page and no download", d.id);
            }
            for url in d.page.iter().chain(d.download.iter().map(|x| &x.url)) {
                if !url.starts_with("https://") || url.len() < 12 || url.contains(char::is_whitespace) {
                    bail!("the dependency {} has a link that is not https: {url}", d.id);
                }
            }
            let mut labels = HashSet::new();
            for x in &d.download {
                if x.label.trim().is_empty() || !labels.insert(x.label.as_str()) {
                    bail!("the dependency {} has a download with no label, or two with one label", d.id);
                }
            }
        }
        // A platform where something is needed must have a program to say whether it is
        // there: nothing else can look.
        for platform in PLATFORMS {
            if !self.dependencies_on(platform).is_empty() && !self.check.contains_key(platform) {
                bail!("it has dependencies on {platform} but no check program for it ([check] {platform} = ...)");
            }
        }
        Ok(())
    }
}

fn is_name(text: &str) -> bool {
    let mut chars = text.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// `a-z`, `0-9` and `-`, 3 to 32 characters, starting with a letter.
pub fn check_id(id: &str, what: &str) -> Result<()> {
    let ok = (3..=32).contains(&id.len())
        && id.starts_with(|c: char| c.is_ascii_lowercase())
        && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if !ok {
        bail!("{what} {id:?} is not 3 to 32 of a-z, 0-9 and -, starting with a letter");
    }
    Ok(())
}

/// A program's path: under `native/<platform>/`, for a platform there is.
fn native_path(platform: &str, path: &str) -> Result<()> {
    if !PLATFORMS.contains(&platform) {
        bail!("{platform} is not one of {PLATFORMS:?}");
    }
    check_path(path)?;
    if !path.starts_with(&format!("native/{platform}/")) {
        bail!("{path} is not under native/{platform}/");
    }
    Ok(())
}

/// A part's roles: at least one, each a role the app offers for its kind, once, with only
/// sources that role has.
fn roles(part: &str, kind: &str, list: &[Role]) -> Result<()> {
    if list.is_empty() {
        bail!("{part} has no role: say where the app is to use it ([[{kind}.role]])");
    }
    let mut seen = HashSet::new();
    for r in list {
        // A role can be offered to more than one kind of part (`studio.video-source`):
        // the one for this kind, or failing that any, so the refusal names the kind.
        let Some(spec) = ROLES.iter().find(|s| s.name == r.name && s.kind == kind).or_else(|| ROLES.iter().find(|s| s.name == r.name)) else {
            let names: Vec<&str> = ROLES.iter().map(|s| s.name).collect();
            bail!("{part}: {:?} is not a role this app offers ({names:?})", r.name);
        };
        if spec.kind != kind {
            bail!("{part}: the role {} is for a {} part, not a {kind}", r.name, spec.kind);
        }
        if !seen.insert(r.name.as_str()) {
            bail!("{part} has the role {} twice", r.name);
        }
        if let Some(sources) = &r.sources {
            if spec.sources.is_empty() {
                bail!("{part}: the role {} has no sources to choose from", r.name);
            }
            if sources.is_empty() {
                bail!("{part}: the role {} lists no sources; leave sources out for all of them", r.name);
            }
            if let Some(bad) = sources.iter().find(|x| !spec.sources.contains(&x.as_str())) {
                bail!("{part}: the role {} has no source {bad:?} (it has {:?})", r.name, spec.sources);
            }
        }
    }
    Ok(())
}

fn settings(list: &[Setting], whose: &str) -> Result<()> {
    let mut keys = HashSet::new();
    for s in list {
        let key_ok = !s.key.is_empty()
            && s.key.len() <= 32
            && s.key.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
        if !key_ok {
            bail!("{whose}: the setting key {:?} is not a-z, 0-9 and _", s.key);
        }
        if !keys.insert(s.key.as_str()) {
            bail!("{whose} has two settings with the key {}", s.key);
        }
        if s.name.trim().is_empty() {
            bail!("{whose}: the setting {} has no name", s.key);
        }
        let only = |what: &str, there: bool| -> Result<()> {
            if there {
                bail!("{whose}: the setting {} is not a slider, so it has no {what}", s.key);
            }
            Ok(())
        };
        match s.kind {
            SettingKind::Slider => {
                let (Some(min), Some(max)) = (s.min, s.max) else {
                    bail!("{whose}: the slider {} needs min and max", s.key);
                };
                if !(min.is_finite() && max.is_finite() && min < max) {
                    bail!("{whose}: the slider {} has min {min} and max {max}", s.key);
                }
                if !(min..=max).contains(&s.default) {
                    bail!("{whose}: the slider {} starts at {} outside {min} to {max}", s.key, s.default);
                }
                if s.step.is_some_and(|x| !(x > 0.0 && x <= max - min)) {
                    bail!("{whose}: the slider {} has a step that does not fit", s.key);
                }
                if s.choices.is_some() {
                    bail!("{whose}: the slider {} has choices", s.key);
                }
            }
            SettingKind::Color => {
                only("min", s.min.is_some())?;
                only("max", s.max.is_some())?;
                only("step", s.step.is_some())?;
                only("unit", s.unit.is_some())?;
                if s.choices.is_some() {
                    bail!("{whose}: the color {} has choices", s.key);
                }
                if s.default.fract() != 0.0 || !(0.0..=WHITE).contains(&s.default) {
                    bail!("{whose}: the color {} starts at {}, which is not a color (0xRRGGBB)", s.key, s.default);
                }
            }
            SettingKind::Switch | SettingKind::Choice => {
                only("min", s.min.is_some())?;
                only("max", s.max.is_some())?;
                only("step", s.step.is_some())?;
                only("unit", s.unit.is_some())?;
                if s.kind == SettingKind::Switch {
                    if s.choices.is_some() {
                        bail!("{whose}: the switch {} has choices", s.key);
                    }
                    if s.default != 0.0 && s.default != 1.0 {
                        bail!("{whose}: the switch {} starts at {}, not 0 or 1", s.key, s.default);
                    }
                } else {
                    let n = s.choices.as_ref().map_or(0, Vec::len);
                    if n < 2 || s.choices.iter().flatten().any(|c| c.trim().is_empty()) {
                        bail!("{whose}: the choice {} needs two or more choices with names", s.key);
                    }
                    if s.default.fract() != 0.0 || s.default < 0.0 || s.default as usize >= n {
                        bail!("{whose}: the choice {} starts at {}, which is not one of its choices", s.key, s.default);
                    }
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub const DENOISE: &str = r#"
[plugin]
id = "webcam-denoise"
name = "Webcam Image Denoise"
version = "0.1.0"
api = 1
author = "Chris"
description = "Takes the grain out."

[[effect]]
id = "temporal"
name = "Temporal"
shader = "video/denoise.wgsl"
passes = ["fs_temporal"]
history = true

[[effect.role]]
name = "studio.video-filter"
sources = ["camera"]

[[effect.setting]]
key = "strength"
name = "Strength"
kind = "slider"
min = 0.0
max = 100.0
default = 75.0
unit = "%"

[[effect]]
id = "maxine"
name = "NVIDIA Maxine"

[[effect.role]]
name = "studio.video-filter"
sources = ["camera"]

[effect.helper]
windows-x64 = "native/windows-x64/maxine.exe"

[[effect.setting]]
key = "strength"
name = "Strength"
kind = "choice"
choices = ["Light", "Strong"]
default = 1

[check]
windows-x64 = "native/windows-x64/maxine.exe"

[permissions]
native_code = true

[[dependency]]
id = "nvidia-rtx"
name = "An NVIDIA RTX graphics card"
kind = "hardware"
parts = ["maxine"]
platforms = ["windows-x64"]
page = "https://docs.nvidia.com/x"

[[dependency]]
id = "nvidia-vfx-runtime"
name = "NVIDIA Video Effects runtime"
kind = "software"
parts = ["maxine"]
platforms = ["windows-x64"]
page = "https://www.nvidia.com/x"

[[dependency.download]]
label = "For RTX 20"
url = "https://download.nvidia.com/a.exe"
"#;

    #[test]
    fn an_encoder_reads_and_needs_a_program_and_leave_to_run_it() {
        let text = r#"
[plugin]
id = "enc"
name = "Enc"
version = "1.0.0"
api = 1
author = "Someone"
description = "An encoder."

[[encoder]]
id = "h264"
name = "Card H.264"

[[encoder.role]]
name = "video.h264-encoder"

[encoder.program]
windows-x64 = "native/windows-x64/enc.exe"

[permissions]
native_code = true
"#;
        let m = Manifest::parse(text).unwrap();
        let parts = m.parts();
        assert_eq!((parts[0].kind, parts[0].id, parts[0].roles[0].name.as_str()), ("encoder", "h264", "video.h264-encoder"));
        assert_eq!(m.parts_on("windows-x64").len(), 1);
        assert!(m.parts_on("windows-arm64").is_empty());
        let refused = |text: String| Manifest::parse(&text).unwrap_err().to_string();
        assert!(refused(text.replace("native_code = true", "native_code = false")).contains("native_code"));
        assert!(refused(text.replace("video.h264-encoder", "game.controller")).contains("is for a controller part"));
        assert!(refused(text.replace("windows-x64 = \"native/windows-x64/enc.exe\"", "")).contains("names no program"));
    }

    #[test]
    fn a_game_reads_and_its_page_is_under_games() {
        let text = r#"
[plugin]
id = "castaway"
name = "Castaway"
version = "0.1.0"
api = 1
author = "A"
description = "Games."

[[game]]
id = "board"
name = "Board"
page = "games/board/index.html"
glyph = "games/board/icon.svg"
most = 8

[[game.role]]
name = "game.app"
"#;
        let m = Manifest::parse(text).unwrap();
        let parts = m.parts();
        assert_eq!((parts[0].kind, parts[0].id, parts[0].roles[0].name.as_str()), ("game", "board", "game.app"));
        assert_eq!(m.game[0].most(), 8);
        let refused = |t: String| format!("{:#}", Manifest::parse(&t).unwrap_err());
        assert!(refused(text.replace("games/board/index.html", "ui/index.html")).contains("under games/"));
        assert!(refused(text.replace("games/board/icon.svg", "games/board/icon.png")).contains("under games/"));
        assert!(refused(text.replace("most = 8", "most = 0")).contains("1 to 64"));
        assert!(refused(text.replace("game.app", "chat.widget")).contains("is for a widget part"));
    }

    #[test]
    fn a_controller_maker_reads_and_needs_a_program_and_leave_to_run_it() {
        let text = r#"
[plugin]
id = "pads"
name = "Pads"
version = "1.0.0"
api = 1
author = "Someone"
description = "Controllers."

[[controller]]
id = "maker"
name = "Maker"

[[controller.role]]
name = "game.controller"

[controller.program]
windows-x64 = "native/windows-x64/pads.exe"

[permissions]
native_code = true
"#;
        let m = Manifest::parse(text).unwrap();
        let parts = m.parts();
        assert_eq!((parts[0].kind, parts[0].id, parts[0].roles[0].name.as_str()), ("controller", "maker", "game.controller"));
        // It is a part only where it has a program.
        assert_eq!(m.parts_on("windows-x64").len(), 1);
        assert!(m.parts_on("windows-arm64").is_empty());
        let refused = |text: String| Manifest::parse(&text).unwrap_err().to_string();
        assert!(refused(text.replace("native_code = true", "native_code = false")).contains("native_code"));
        assert!(refused(text.replace("native/windows-x64/pads.exe", "pads.exe")).contains("native/"));
        assert!(refused(text.replace("game.controller", "chat.widget")).contains("is for a widget part"));
        assert!(refused(text.replace("windows-x64 = \"native/windows-x64/pads.exe\"", "")).contains("names no program"));
    }

    #[test]
    fn roles_say_where_a_part_is_used() {
        let m = Manifest::parse(DENOISE).unwrap();
        let role = &m.effect[0].role[0];
        assert_eq!(role.name, "studio.video-filter");
        assert!(role.offered_for("camera") && !role.offered_for("display"));
        let bad = |from: &str, to: &str| Manifest::parse(&DENOISE.replacen(from, to, 1)).unwrap_err().to_string();
        let first = "[[effect.role]]\nname = \"studio.video-filter\"\nsources = [\"camera\"]\n";
        assert!(bad(first, "").contains("no role"));
        assert!(bad("name = \"studio.video-filter\"", "name = \"studio.anything\"").contains("not a role"));
        assert!(bad("name = \"studio.video-filter\"", "name = \"voice.noise-suppressor\"").contains("for a suppressor part"));
        assert!(bad("sources = [\"camera\"]", "sources = [\"microwave\"]").contains("microwave"));
        assert!(bad("sources = [\"camera\"]", "sources = []").contains("lists no sources"));
        assert!(bad(first, &format!("{first}\n{first}")).contains("twice"));
    }

    pub const SHARE: &str = r#"
[plugin]
id = "ripple"
name = "Ripple"
version = "0.1.0"
api = 1
author = "Chris"
description = "Music."

[permissions]
local_app = { pipe = "ripple" }

[[widget]]
id = "now-playing"
name = "Now playing"
layout = "ui/now-playing.toml"

[[widget.role]]
name = "chat.widget"

[[widget.role]]
name = "studio.video-source"

[[widget.setting]]
key = "collapsed"
name = "Smaller"
kind = "switch"
default = 0

[[share]]
id = "music"
name = "Music from Ripple"
module = "audio/ripple.wasm"
program = "Ripple.exe"
widget = "now-playing"
audio = { pipe = "ripple-audio" }

[[share.role]]
name = "voice.shared-audio"

[[share.role]]
name = "studio.audio-source"

[[share.grant]]
id = "seek"
name = "Seek and pause"

[[share.packet]]
name = "song"
from = "host"
size = 65536

[[share.packet]]
name = "seek"
from = "listener"
needs = "seek"
size = 64
"#;

    #[test]
    fn widgets_and_shares_read() {
        let m = Manifest::parse(SHARE).unwrap();
        let kinds: Vec<&str> = m.parts().iter().map(|p| p.kind).collect();
        assert_eq!(kinds, ["widget", "share"]);
        assert_eq!(m.share[0].packet[1].needs.as_deref(), Some("seek"));
        let names = m.layout_names(&m.widget[0]);
        assert_eq!((names.settings, names.switches, names.grants), (vec!["collapsed"], vec!["collapsed"], vec!["seek"]));
        let bad = |from: &str, to: &str| {
            let text = SHARE.replacen(from, to, 1);
            assert_ne!(text, SHARE, "{from} is not in the example");
            Manifest::parse(&text).unwrap_err().to_string()
        };
        assert!(bad("name = \"chat.widget\"", "name = \"voice.shared-audio\"").contains("for a share part"));
        assert!(bad("needs = \"seek\"", "needs = \"skip\"").contains("grant skip"));
        assert!(bad("from = \"host\"\nsize = 65536", "from = \"host\"\nsize = 65537").contains("outside"));
        assert!(bad("from = \"host\"\nsize = 65536", "from = \"host\"\nneeds = \"seek\"\nsize = 1").contains("needs no grant"));
        assert!(bad("name = \"seek\"\nfrom", "name = \"song\"\nfrom").contains("two packets"));
        assert!(bad("widget = \"now-playing\"", "widget = \"later\"").contains("not a widget part"));
        assert!(bad("program = \"Ripple.exe\"", "program = \"C:/Ripple.exe\"").contains("file name"));
        assert!(bad("pipe = \"ripple\"", "pipe = \"../x\"").contains("pipe"));
        assert_eq!(m.share[0].audio.as_ref().unwrap().pipe, "ripple-audio");
        assert!(bad("pipe = \"ripple-audio\"", "pipe = \"a b\"").contains("audio pipe"));
        assert!(bad("[permissions]\nlocal_app = { pipe = \"ripple\" }\n", "").contains("local_app"));
        assert!(bad("layout = \"ui/now-playing.toml\"", "layout = \"now-playing.toml\"").contains("under ui/"));
    }

    #[test]
    fn credit_free_licenses_are_told_apart() {
        assert!(credit_free("0BSD") && credit_free("Unlicense OR MIT") && credit_free("(CC0-1.0)"));
        assert!(!credit_free("MIT") && !credit_free("MIT OR Apache-2.0") && !credit_free("(MIT OR Apache-2.0) AND Unicode-3.0"));
        assert!(!credit_free("0BSD AND MIT"));
    }

    #[test]
    fn the_denoiser_reads() {
        let m = Manifest::parse(DENOISE).unwrap();
        assert_eq!(m.plugin.id, "webcam-denoise");
        assert_eq!(m.parts().len(), 2);
        // The helper part is only where it has a program, and so are its dependencies.
        assert_eq!(m.parts_on("windows-x64").len(), 2);
        assert_eq!(m.parts_on("windows-arm64").len(), 1);
        assert_eq!(m.dependencies_on("windows-x64").len(), 2);
        assert!(m.dependencies_on("windows-arm64").is_empty());
        assert_eq!(m.effect[1].setting[0].fit(7.0), 1.0);
        assert_eq!(m.effect[0].setting[0].fit(f32::NAN), 75.0);
        assert_eq!(m.effect[0].setting[0].fit(250.0), 100.0);
    }

    #[test]
    fn mistakes_are_refused_with_what_is_wrong() {
        let bad = |from: &str, to: &str| {
            let text = DENOISE.replacen(from, to, 1);
            assert_ne!(text, DENOISE, "{from} is not in the example");
            Manifest::parse(&text).unwrap_err().to_string()
        };
        assert!(bad("api = 1", "api = 2").contains("version 2"));
        assert!(bad("id = \"webcam-denoise\"", "id = \"Webcam\"").contains("id"));
        assert!(bad("unit = \"%\"", "unit = \"%\"\ncolour = 1").contains("colour"));
        assert!(bad("native_code = true", "native_code = false").contains("native_code"));
        assert!(
            bad(
                "[check]\nwindows-x64 = \"native/windows-x64/maxine.exe\"",
                "[check]\nwindows-arm64 = \"native/windows-arm64/check\""
            )
            .contains("no check program")
        );
        assert!(bad("[check]\nwindows-x64 = \"native/", "[check]\nwindows-x64 = \"video/").contains("not under native"));
        assert!(bad("page = \"https://www.nvidia.com/x\"", "page = \"http://www.nvidia.com/x\"").contains("https"));
        assert!(bad("parts = [\"maxine\"]", "parts = [\"nope\"]").contains("nope"));
        assert!(bad("default = 75.0", "default = 175.0").contains("outside"));
        assert!(bad("default = 1\n", "default = 2\n").contains("not one of its choices"));
        assert!(bad("[permissions]", "[permissions]\nlocal_app = { pipe = \"ripple\" }\n").contains("no share part"));
        // Credits: what a license asks for, linked, and nothing a license does not ask for.
        let credits = |extra: &str| DENOISE.replacen("description = \"Takes the grain out.\"\n", &format!("description = \"Takes the grain out.\"\n{extra}"), 1);
        let one = "\n[[plugin.credit]]\nname = \"serde\"\nurl = \"https://github.com/serde-rs/serde\"\nlicense = \"MIT OR Apache-2.0\"\n";
        assert_eq!(Manifest::parse(&credits(one)).unwrap().plugin.credit[0].name, "serde");
        let err = |text: String| Manifest::parse(&text).unwrap_err().to_string();
        assert!(err(credits(&one.replace("MIT OR Apache-2.0", "Unlicense OR MIT"))).contains("does not ask"));
        assert!(err(credits(&one.replace("https://github", "http://github"))).contains("https"));
        assert!(err(credits(&one.replace("license = \"MIT OR Apache-2.0\"\n", ""))).contains("license"));
        assert!(err(credits(&format!("{one}{one}"))).contains("twice"));
        // The plugin's own settings sit under [plugin]; the old top-level table is refused.
        let own = "description = \"Takes the grain out.\"\n\n[[plugin.setting]]\nkey = \"quality\"\nname = \"High quality\"\nkind = \"switch\"\ndefault = 1\n";
        let m = Manifest::parse(&DENOISE.replacen("description = \"Takes the grain out.\"\n", own, 1)).unwrap();
        assert_eq!(m.plugin.setting[0].key, "quality");
        assert!(bad("description = \"Takes the grain out.\"\n", &own.replace("[[plugin.setting]]", "[[setting]]")).contains("setting"));
    }

    const ELEMENTS: &str = r#"
[plugin]
id = "elements"
name = "Elements"
version = "0.1.0"
api = 1
author = "Chris"
description = "Goals."

[permissions]
native_code = true
stream_events = true

[[source]]
id = "sub-goal"
name = "Sub goal"
helper = { windows-x64 = "native/windows-x64/elements.exe" }
size = [800, 140]

[[source.role]]
name = "studio.video-source"

[[source.setting]]
key = "fill"
name = "Bar"
kind = "color"
default = 0x9ccfd8

[[source.text]]
key = "title"
name = "Title"
most = 10
default = "Sub goal"
"#;

    #[test]
    fn a_source_part_reads_with_its_color_and_text() {
        let m = Manifest::parse(ELEMENTS).unwrap();
        let s = &m.source[0];
        assert_eq!(s.size, Some([800, 140]));
        assert_eq!(m.parts()[0].kind, "source");
        // It exists only where it has a program.
        assert_eq!(m.parts_on("windows-x64").len(), 1);
        assert!(m.parts_on("windows-arm64").is_empty());
        let fill = &s.setting[0];
        assert_eq!(fill.default, 0x9ccfd8 as f32);
        assert_eq!(fill.fit(-5.0), 0.0);
        assert_eq!(fill.fit(1e9), WHITE);
        assert_eq!(fill.fit(1234.4), 1234.0);
        assert_eq!(fill.fit(f32::NAN), fill.default);
        assert_eq!(fill.range(), (0.0, WHITE));
        assert_eq!(s.text[0].fit("A very long
title indeed"), "A very lon");
        assert_eq!(m.permissions.in_words(), vec!["Runs a program of its own on this PC", "Sees your stream's chat and events"]);

        let refuse = |from: &str, to: &str, why: &str| {
            let e = Manifest::parse(&ELEMENTS.replace(from, to)).err().unwrap_or_else(|| panic!("{to} was taken")).to_string();
            assert!(e.contains(why), "{e}");
        };
        // A program is native code, and stream events need a part to be told them.
        refuse("native_code = true
", "", "native_code");
        refuse("size = [800, 140]", "size = [8, 140]", "outside");
        refuse("default = 0x9ccfd8", "default = 16777216", "not a color");
        refuse("default = 0x9ccfd8", "default = 0.5", "not a color");
        refuse("kind = \"color\"", "kind = \"color\"
min = 0", "no min");
        refuse("most = 10", "most = 500", "characters");
        refuse("default = \"Sub goal\"", "default = \"A title too long\"", "more than it takes");
        refuse("key = \"title\"", "key = \"fill\"", "two settings or texts");
        refuse("helper = { windows-x64 = \"native/windows-x64/elements.exe\" }", "helper = {}", "names no program");
        // The same role is a widget's too: the kind is what tells them apart.
        refuse("name = \"studio.video-source\"", "name = \"studio.automation\"", "is for a automation part");
        refuse("name = \"studio.video-source\"", "name = \"chat.widget\"", "is for a widget part");
    }
}
