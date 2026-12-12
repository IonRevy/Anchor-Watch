//! A widget's layout (`ui/<name>.toml`): what the widget shows and where, as a flat list
//! of elements that Anchor Watch draws with its own controls, in the user's theme.
//!
//! A plugin never draws its widget itself. It names elements (rows, columns, text,
//! pictures, buttons, a timeline, a list, custom drawings), where each sits (its `in`), and
//! a few style choices from fixed sets (a size, a tone, a border or none, a button or just
//! a glyph). Colors, fonts, spacing and corner radii are the theme's, never the plugin's,
//! so the same layout is drawn the same way in the chat and as a Studio layer.
//!
//! What changes (a song's title, where it is) comes from the plugin's module as **state**,
//! which elements read through bindings: `{title}`, `{!playing}`, `Next: {next.title}`.
//!
//! The widget itself is the app's: its box, the line at its top with the button that makes
//! it smaller, and the tab it is while smaller. A layout only says what that line shows
//! ([`Head`]) and draws what is under it; it has no button to fold itself and no mode for
//! being small.

use std::collections::{HashMap, HashSet};

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

use crate::check_path;

/// A layout has at most this many elements.
pub const MOST_ELEMENTS: usize = 200;
/// A glyph's SVG is at most this large.
pub const MOST_GLYPH: usize = 16 * 1024;
/// A picture the plugin carries is at most this large.
pub const MOST_PICTURE: usize = 512 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Layout {
    /// What the app shows at the top of the widget over the chat and the call, and of the
    /// widget made smaller. Without one, the app shows the widget part's name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<Head>,
    /// The ways what is under that line can be drawn (over the chat, in the Studio), tried in order.
    pub mode: Vec<Mode>,
    pub element: Vec<Element>,
}

/// The top line of a widget over the chat and the call, which the app draws: a picture or
/// a glyph, a title, a note under it, and the app's own button that makes the widget
/// smaller. Made smaller, the widget is this alone on one thin line (a tab, which the app
/// puts at the top beside the other widgets' tabs): the picture, the title and the note,
/// the layout's `tab` row if it names one, and the app's button that makes it whole again.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Head {
    /// A picture: a binding (`{cover}`) or a file the plugin carries. Or a glyph, not both.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub glyph: Option<String>,
    /// The glyph's color, by the theme's name for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone: Option<Tone>,
    /// Text with bindings: `{title}`.
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Shown in the title's place while the title reads as nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub empty: Option<String>,
    /// A row of the layout's elements (in nothing) drawn in the tab after the text: the
    /// one or two controls worth keeping at hand while the widget is small.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab: Option<String>,
    /// A row, column or stack of the layout (in nothing) drawn under the title and the note, beside
    /// the picture: with it the picture is as tall as the two together (a cover with the
    /// song's name and its timeline to its right), and what the mode draws goes under both.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub beside: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Mode {
    pub id: String,
    /// The element the mode draws: a row, a column or a stack with no `in`.
    pub root: String,
    /// Used while this binding holds. The last mode has none: it is used otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Row,
    Column,
    Stack,
    Text,
    Picture,
    Glyph,
    Button,
    Timeline,
    List,
    Draw,
    Spacer,
}

impl Kind {
    fn holds(self) -> bool {
        matches!(self, Kind::Row | Kind::Column | Kind::Stack)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Align {
    Start,
    Center,
    End,
    Stretch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Justify {
    Start,
    Center,
    End,
    Between,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Size {
    Small,
    Normal,
    Large,
}

/// A color, by the theme's name for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tone {
    Text,
    Subtle,
    Muted,
    Love,
    Gold,
    Rose,
    Foam,
    Iris,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Weight {
    Normal,
    Bold,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Shape {
    Square,
    Wide,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Round {
    None,
    Small,
    Middle,
    Full,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Look {
    /// A button the theme draws: a filled shape with the glyph or label in it.
    Button,
    /// Just the glyph, with nothing drawn around it.
    Glyph,
}

/// One element. Which fields an element may have depends on its kind; the rest are refused.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Element {
    pub id: String,
    pub kind: Option<Kind>,
    /// The row, column, stack or list it sits in. None: a mode's root.
    #[serde(default, rename = "in", skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// Shown only while this binding holds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,
    /// Its share of the room left in its row or column (0: only what it needs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grow: Option<u8>,
    /// What a screen reader says for it (required for a button that shows only a glyph).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,

    // Rows, columns and stacks.
    /// The space between what it holds, in the theme's steps (0 to 3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gap: Option<u8>,
    /// The space inside its edges, in the theme's steps (0 to 3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pad: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub align: Option<Align>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub justify: Option<Justify>,
    /// A border drawn round it (rows, columns, stacks, pictures, buttons).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub border: Option<bool>,

    // Text, and a button's label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<Size>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone: Option<Tone>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weight: Option<Weight>,
    /// At most this many lines, the rest cut with an ellipsis (1 to 4).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lines: Option<u8>,

    // Pictures.
    /// A picture the module sends (`{cover}`) or one the plugin carries (`ui/logo.png`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shape: Option<Shape>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round: Option<Round>,
    /// As tall as the row it is in, and no smaller than its `size`: the picture and what
    /// is beside it begin and end on the same lines.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tall: Option<bool>,

    // Glyphs and buttons.
    /// A glyph the plugin carries, an SVG under `ui/`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub glyph: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub look: Option<Look>,
    /// What pressing it does: a name the module gets, or `toggle:<setting>` for one of the
    /// widget's switches, which the app keeps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    /// Sent with the action: a fixed text or a binding (`{item.id}` in a list's row).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    /// It can be used only while this binding holds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<String>,

    // The timeline.
    /// Where it is, in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    /// How long it is, in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length: Option<String>,
    /// While this holds the app moves `at` on by itself between the module's updates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moving: Option<String>,
    /// A waveform drawn along it: a list of loudnesses from 0 to 255.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wave: Option<String>,
    /// Whether the track (or the waveform) shows, while this holds; always without it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track: Option<String>,
    /// Whether the time where it is shows, while this holds; always without it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub elapsed: Option<String>,
    /// Whether the whole length shows, while this holds; always without it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<String>,

    // Lists.
    /// The state list it shows, one row each. Its one child is the row, which reads the
    /// row's own values as `{item.<name>}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub items: Option<String>,
    /// Picking a row: the module gets this action with the row's `value`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pick: Option<String>,
    /// Dragging rows into another order: the module gets this action with the new order of
    /// the rows' `value`s.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reorder: Option<String>,

    // Custom drawings.
    /// The custom element's name, which the module draws (`aw_widget_draw`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Its height, in the theme's steps (1 to 40).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u8>,
}

/// What a widget's layout may refer to besides its module's state: the settings of its
/// widget part, and the grants of the shares that feed it.
pub struct Names<'a> {
    pub settings: Vec<&'a str>,
    pub switches: Vec<&'a str>,
    pub grants: Vec<&'a str>,
}

impl Element {
    /// The names of the fields it has, besides its id, kind and `in`.
    fn fields(&self) -> Vec<&'static str> {
        let mut out = Vec::new();
        let mut has = |name: &'static str, there: bool| {
            if there {
                out.push(name);
            }
        };
        has("when", self.when.is_some());
        has("grow", self.grow.is_some());
        has("label", self.label.is_some());
        has("gap", self.gap.is_some());
        has("pad", self.pad.is_some());
        has("align", self.align.is_some());
        has("justify", self.justify.is_some());
        has("border", self.border.is_some());
        has("text", self.text.is_some());
        has("size", self.size.is_some());
        has("tone", self.tone.is_some());
        has("weight", self.weight.is_some());
        has("lines", self.lines.is_some());
        has("source", self.source.is_some());
        has("shape", self.shape.is_some());
        has("round", self.round.is_some());
        has("tall", self.tall.is_some());
        has("glyph", self.glyph.is_some());
        has("look", self.look.is_some());
        has("action", self.action.is_some());
        has("value", self.value.is_some());
        has("enabled", self.enabled.is_some());
        has("at", self.at.is_some());
        has("length", self.length.is_some());
        has("moving", self.moving.is_some());
        has("wave", self.wave.is_some());
        has("track", self.track.is_some());
        has("elapsed", self.elapsed.is_some());
        has("total", self.total.is_some());
        has("items", self.items.is_some());
        has("pick", self.pick.is_some());
        has("reorder", self.reorder.is_some());
        has("name", self.name.is_some());
        has("height", self.height.is_some());
        out
    }
}

/// The fields each kind may have (besides id, kind, in, when, grow and label).
fn allowed(kind: Kind) -> &'static [&'static str] {
    match kind {
        Kind::Row | Kind::Column | Kind::Stack => &["gap", "pad", "align", "justify", "border"],
        Kind::Text => &["text", "size", "tone", "weight", "lines"],
        Kind::Picture => &["source", "size", "shape", "round", "border", "tall"],
        Kind::Glyph => &["glyph", "size", "tone"],
        Kind::Button => &["glyph", "text", "look", "border", "tone", "size", "action", "value", "enabled"],
        Kind::Timeline => &["at", "length", "moving", "wave", "track", "elapsed", "total", "action", "enabled"],
        Kind::List => &["items", "pick", "reorder", "value", "enabled", "gap"],
        Kind::Draw => &["name", "height"],
        Kind::Spacer => &[],
    }
}

impl Layout {
    /// Reads a layout and checks it against what it may refer to. `has` says whether a
    /// file is in the plugin.
    pub fn parse(text: &str, names: &Names, has: &dyn Fn(&str) -> bool) -> Result<Layout> {
        let layout: Layout = toml::from_str(text).map_err(|e| anyhow::anyhow!("{}", e.message()))?;
        layout.validate(names, has)?;
        Ok(layout)
    }

    /// The files it names: glyphs and pictures the plugin carries.
    pub fn files(&self) -> Vec<&str> {
        let mut out = Vec::new();
        for e in &self.element {
            out.extend(e.glyph.as_deref());
            out.extend(e.source.as_deref().filter(|s| !s.starts_with('{')));
        }
        if let Some(h) = &self.head {
            out.extend(h.glyph.as_deref());
            out.extend(h.picture.as_deref().filter(|s| !s.starts_with('{')));
        }
        out.sort_unstable();
        out.dedup();
        out
    }

    fn validate(&self, names: &Names, has: &dyn Fn(&str) -> bool) -> Result<()> {
        if self.element.is_empty() {
            bail!("it has no elements");
        }
        if self.element.len() > MOST_ELEMENTS {
            bail!("it has more than {MOST_ELEMENTS} elements");
        }
        let mut kinds: HashMap<&str, Kind> = HashMap::new();
        let mut parents: HashMap<&str, Option<&str>> = HashMap::new();
        let mut children: HashMap<&str, usize> = HashMap::new();
        for e in &self.element {
            key(&e.id, "an element's id")?;
            let id = e.id.as_str();
            let Some(kind) = e.kind else {
                bail!("{id} has no kind");
            };
            if kinds.insert(id, kind).is_some() {
                bail!("two elements have the id {id}");
            }
            let extra: Vec<&str> = e.fields().into_iter().filter(|f| !["when", "grow", "label"].contains(f) && !allowed(kind).contains(f)).collect();
            if !extra.is_empty() {
                bail!("{id} is a {kind:?} element, which has no {}", extra.join(", "));
            }
            match e.parent.as_deref() {
                Some(p) => {
                    // The one it sits in comes before it, so there can be no loop.
                    let Some(pk) = kinds.get(p).copied().filter(|_| p != id) else {
                        bail!("{id} is in {p}, which is not an element before it");
                    };
                    if !pk.holds() && pk != Kind::List {
                        bail!("{id} is in {p}, a {pk:?} element, which holds nothing");
                    }
                    let n = children.entry(p).or_default();
                    *n += 1;
                    if pk == Kind::List && *n > 1 {
                        bail!("the list {p} has more than one row element in it");
                    }
                }
                None if !kind.holds() => bail!("{id} is in nothing, but only a row, column or stack can be a mode's root"),
                None => {}
            }
            parents.insert(id, e.parent.as_deref());
        }
        // Inside a list's row, `{item.x}` is that row's value.
        let in_list = |id: &str| -> bool {
            let mut up = parents.get(id).copied().flatten();
            while let Some(p) = up {
                if kinds.get(p) == Some(&Kind::List) {
                    return true;
                }
                up = parents.get(p).copied().flatten();
            }
            false
        };
        for e in &self.element {
            let id = e.id.as_str();
            let kind = kinds[id];
            let item = in_list(id);
            let one = |what: &str, text: &Option<String>| -> Result<()> {
                if let Some(t) = text {
                    binding(t, names, item).map_err(|err| anyhow::anyhow!("{id}'s {what}: {err}"))?;
                }
                Ok(())
            };
            for (what, text) in [
                ("when", &e.when),
                ("enabled", &e.enabled),
                ("at", &e.at),
                ("length", &e.length),
                ("moving", &e.moving),
                ("wave", &e.wave),
                ("track", &e.track),
                ("elapsed", &e.elapsed),
                ("total", &e.total),
                ("items", &e.items),
            ] {
                one(what, text)?;
            }
            for (what, text) in [("text", &e.text), ("label", &e.label), ("value", &e.value)] {
                if let Some(t) = text {
                    if t.chars().count() > 200 {
                        bail!("{id}'s {what} is longer than 200 characters");
                    }
                    // A list's value is each row's: it reads the row.
                    let item = item || (kind == Kind::List && what == "value");
                    template(t, names, item).map_err(|err| anyhow::anyhow!("{id}'s {what}: {err}"))?;
                }
            }
            for (what, a) in [("action", &e.action), ("pick", &e.pick), ("reorder", &e.reorder)] {
                if let Some(a) = a {
                    action(a, names).map_err(|err| anyhow::anyhow!("{id}'s {what}: {err}"))?;
                }
            }
            for (what, n, most) in [("gap", e.gap, 3), ("pad", e.pad, 3), ("grow", e.grow, 9), ("lines", e.lines, 4), ("height", e.height, 40)] {
                if n.is_some_and(|n| n > most || (what == "lines" || what == "height") && n == 0) {
                    bail!("{id}'s {what} is outside {} to {most}", if what == "lines" || what == "height" { 1 } else { 0 });
                }
            }
            if let Some(g) = &e.glyph {
                file(g, "svg", has).map_err(|err| anyhow::anyhow!("{id}'s glyph: {err}"))?;
            }
            if let Some(s) = &e.source {
                if s.starts_with('{') {
                    one("source", &e.source)?;
                } else {
                    file(s, "png or jpg", has).map_err(|err| anyhow::anyhow!("{id}'s source: {err}"))?;
                }
            }
            match kind {
                Kind::Text if e.text.is_none() => bail!("{id} is a text element with no text"),
                Kind::Picture if e.source.is_none() => bail!("{id} is a picture with no source"),
                Kind::Glyph if e.glyph.is_none() => bail!("{id} is a glyph element with no glyph"),
                Kind::Button => {
                    if e.glyph.is_none() && e.text.is_none() {
                        bail!("{id} is a button with neither a glyph nor text");
                    }
                    if e.text.is_none() && e.label.is_none() {
                        bail!("{id} shows only a glyph, so it needs a label for screen readers");
                    }
                    if e.action.is_none() {
                        bail!("{id} is a button with no action");
                    }
                }
                Kind::Timeline if e.at.is_none() || e.length.is_none() => bail!("{id} is a timeline without at and length"),
                Kind::List => {
                    if e.items.is_none() {
                        bail!("{id} is a list with no items");
                    }
                    if children.get(id).copied().unwrap_or(0) != 1 {
                        bail!("{id} is a list with no row element in it");
                    }
                }
                Kind::Draw => {
                    let Some(n) = &e.name else {
                        bail!("{id} is a custom drawing with no name");
                    };
                    key(n, "a custom drawing's name").map_err(|err| anyhow::anyhow!("{id}: {err}"))?;
                    if e.height.is_none() {
                        bail!("{id} is a custom drawing with no height");
                    }
                }
                _ => {}
            }
        }
        // Modes: each draws a root; the last is used when no other's binding holds.
        if self.mode.is_empty() {
            bail!("it has no mode ([[mode]] with a root)");
        }
        let mut seen = HashSet::new();
        for (i, m) in self.mode.iter().enumerate() {
            key(&m.id, "a mode's id")?;
            if !seen.insert(m.id.as_str()) {
                bail!("two modes have the id {}", m.id);
            }
            match parents.get(m.root.as_str()) {
                Some(None) => {}
                Some(Some(_)) => bail!("the mode {} draws {}, which is inside another element", m.id, m.root),
                None => bail!("the mode {} draws {}, which is not an element", m.id, m.root),
            }
            let last = i + 1 == self.mode.len();
            match (&m.when, last) {
                (Some(w), false) => binding(w, names, false).map_err(|err| anyhow::anyhow!("the mode {}: {err}", m.id))?,
                (None, true) => {}
                (None, false) => bail!("the mode {} has no when, so the modes after it are never used", m.id),
                (Some(_), true) => bail!("the last mode, {}, has a when: the last is used when no other is, so it has none", m.id),
            }
        }
        // The head: what the app's top line shows, and the row it draws in the tab.
        if let Some(h) = &self.head {
            for (what, text) in [("title", Some(&h.title)), ("note", h.note.as_ref()), ("empty", h.empty.as_ref())] {
                let Some(t) = text else { continue };
                if t.chars().count() > 200 {
                    bail!("the head's {what} is longer than 200 characters");
                }
                template(t, names, false).map_err(|err| anyhow::anyhow!("the head's {what}: {err}"))?;
            }
            if h.picture.is_some() && h.glyph.is_some() {
                bail!("the head has a picture and a glyph: it shows one of them");
            }
            if let Some(g) = &h.glyph {
                file(g, "svg", has).map_err(|err| anyhow::anyhow!("the head's glyph: {err}"))?;
            }
            if let Some(s) = &h.picture {
                if s.starts_with('{') {
                    binding(s, names, false).map_err(|err| anyhow::anyhow!("the head's picture: {err}"))?;
                } else {
                    file(s, "png or jpg", has).map_err(|err| anyhow::anyhow!("the head's picture: {err}"))?;
                }
            }
            if let Some(t) = &h.tab {
                match parents.get(t.as_str()) {
                    Some(None) => {}
                    Some(Some(_)) => bail!("the head's tab, {t}, is inside another element"),
                    None => bail!("the head's tab, {t}, is not an element"),
                }
                if kinds.get(t.as_str()) != Some(&Kind::Row) {
                    bail!("the head's tab is one line: {t} has to be a row");
                }
            }
            if let Some(b) = &h.beside {
                match parents.get(b.as_str()) {
                    Some(None) => {}
                    Some(Some(_)) => bail!("the head's beside, {b}, is inside another element"),
                    None => bail!("the head's beside, {b}, is not an element"),
                }
                if h.picture.is_none() {
                    bail!("the head's beside is what sits beside its picture: the head has none");
                }
                if h.tab.as_ref() == Some(b) || self.mode.iter().any(|m| &m.root == b) {
                    bail!("the head's beside, {b}, is drawn elsewhere already");
                }
            }
        }
        let roots: HashSet<&str> = self
            .mode
            .iter()
            .map(|m| m.root.as_str())
            .chain(self.head.as_ref().and_then(|h| h.tab.as_deref()))
            .chain(self.head.as_ref().and_then(|h| h.beside.as_deref()))
            .collect();
        if let Some(e) = self.element.iter().find(|e| e.parent.is_none() && !roots.contains(e.id.as_str())) {
            bail!("{} is in nothing and no mode draws it", e.id);
        }
        Ok(())
    }
}

/// `a-z`, `0-9`, `_` and `-`, 1 to 32 characters.
fn key(text: &str, what: &str) -> Result<()> {
    let ok = (1..=32).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-');
    if !ok {
        bail!("{what} {text:?} is not 1 to 32 of a-z, 0-9, _ and -");
    }
    Ok(())
}

/// A name a binding reads: state (`title`, `next.title`), a widget setting
/// (`setting.queue`), a grant (`grant.seek`), where the widget is drawn (`place.chat`,
/// `place.studio`), or inside a list's row, the row's value (`item.title`).
fn name(text: &str, names: &Names, item: bool) -> Result<()> {
    let parts: Vec<&str> = text.split('.').collect();
    if parts.len() > 4 || parts.iter().any(|p| p.is_empty() || p.len() > 32 || !p.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')) {
        bail!("{text:?} is not a name (a-z, 0-9 and _, parts joined by dots)");
    }
    match parts[0] {
        "setting" => {
            if parts.len() != 2 || !names.settings.contains(&parts[1]) {
                bail!("{text} is not one of the widget's settings ({:?})", names.settings);
            }
        }
        "grant" => {
            if parts.len() != 2 || !names.grants.contains(&parts[1]) {
                bail!("{text} is not a grant of a share that feeds this widget ({:?})", names.grants);
            }
        }
        "place" => {
            if parts.len() != 2 || !PLACES.contains(&parts[1]) {
                bail!("{text} is not a place a widget is drawn ({PLACES:?})");
            }
        }
        "item" if !item => bail!("{text} reads a list's row, but it is not inside a list"),
        _ => {}
    }
    Ok(())
}

/// Where a widget is drawn, as `{place.<name>}` reads it: over the chat (or the call's
/// stage) as controls, or on a Studio layer as a picture.
pub const PLACES: [&str; 2] = ["chat", "studio"];

/// A field that is one binding: `{name}` or `{!name}`.
fn binding(text: &str, names: &Names, item: bool) -> Result<()> {
    let Some(inner) = text.strip_prefix('{').and_then(|t| t.strip_suffix('}')) else {
        bail!("{text:?} is not a binding like {{name}} or {{!name}}");
    };
    name(inner.strip_prefix('!').unwrap_or(inner), names, item)
}

/// Text with bindings in it: `Next: {next.title}`. `{{` and `}}` are braces.
fn template(text: &str, names: &Names, item: bool) -> Result<()> {
    let mut rest = text;
    while let Some(i) = rest.find(['{', '}']) {
        let (c, after) = (rest.as_bytes()[i], &rest[i + 1..]);
        if after.starts_with(c as char) {
            rest = &after[1..];
            continue;
        }
        if c == b'}' {
            bail!("{text:?} has a }} with no {{ before it");
        }
        let Some(end) = after.find('}') else {
            bail!("{text:?} has a {{ with no }} after it");
        };
        name(&after[..end], names, item)?;
        rest = &after[end + 1..];
    }
    Ok(())
}

/// An action: a name the module gets, `toggle:<switch>` for one of the widget's own, or
/// `open:<name>` to open the `https` link that name reads (`open:url`, `open:item.url`) in the
/// user's browser.
fn action(text: &str, names: &Names) -> Result<()> {
    if let Some(s) = text.strip_prefix("toggle:") {
        if !names.switches.contains(&s) {
            bail!("{text} toggles {s}, which is not one of the widget's switches ({:?})", names.switches);
        }
        return Ok(());
    }
    if let Some(s) = text.strip_prefix("open:") {
        return name(s, names, true).map_err(|e| anyhow::anyhow!("{text} opens what a name reads: {e}"));
    }
    key(text, "an action")
}

/// A file the plugin carries under `ui/`, of a kind the extension says.
fn file(path: &str, want: &str, has: &dyn Fn(&str) -> bool) -> Result<()> {
    check_path(path)?;
    let lower = path.to_ascii_lowercase();
    let ok = match want {
        "svg" => lower.ends_with(".svg"),
        _ => lower.ends_with(".png") || lower.ends_with(".jpg") || lower.ends_with(".jpeg"),
    };
    if !path.starts_with("ui/") || !ok {
        bail!("{path} is not a {want} under ui/");
    }
    if !has(path) {
        bail!("{path} is not in the plugin");
    }
    Ok(())
}

/// A picture the plugin carries: a PNG or a JPEG, by its first bytes, small enough.
pub fn picture(bytes: &[u8]) -> Result<&'static str> {
    if bytes.len() > MOST_PICTURE {
        bail!("it is larger than {} KB", MOST_PICTURE / 1024);
    }
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Ok("image/png")
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Ok("image/jpeg")
    } else {
        bail!("it is neither a PNG nor a JPEG")
    }
}

const GLYPH_TAGS: [&str; 9] = ["svg", "g", "path", "circle", "ellipse", "rect", "line", "polyline", "polygon"];
const GLYPH_ATTRS: [&str; 27] = [
    "viewBox", "xmlns", "width", "height", "d", "cx", "cy", "r", "rx", "ry", "x", "y", "x1", "y1", "x2", "y2", "points", "transform",
    "fill", "stroke", "stroke-width", "stroke-linecap", "stroke-linejoin", "stroke-miterlimit", "fill-rule", "clip-rule", "opacity",
];

/// A glyph made safe and colorless: only shapes and paths, no scripts, links, styles or
/// pictures, rewritten from what was read (nothing passes through as it came). Every fill
/// and stroke that is not `none` becomes `currentColor`, so the app colors it with the
/// theme; the size is left to the app.
pub fn glyph(svg: &[u8]) -> Result<String> {
    if svg.len() > MOST_GLYPH {
        bail!("it is larger than {} KB", MOST_GLYPH / 1024);
    }
    let text = std::str::from_utf8(svg).map_err(|_| anyhow::anyhow!("it is not UTF-8"))?;
    let mut out = String::new();
    let mut open: Vec<&str> = Vec::new();
    let mut rest = text.trim_start_matches('\u{feff}');
    let mut roots = 0;
    loop {
        let Some(lt) = rest.find('<') else {
            if !rest.trim().is_empty() {
                bail!("it has text outside its tags");
            }
            break;
        };
        if !rest[..lt].trim().is_empty() {
            bail!("it has text in it; a glyph is only shapes");
        }
        rest = &rest[lt..];
        if let Some(after) = rest.strip_prefix("<?xml") {
            let end = after.find("?>").ok_or_else(|| anyhow::anyhow!("its <?xml is not closed"))?;
            rest = &after[end + 2..];
            continue;
        }
        if let Some(after) = rest.strip_prefix("<!--") {
            let end = after.find("-->").ok_or_else(|| anyhow::anyhow!("a comment is not closed"))?;
            rest = &after[end + 3..];
            continue;
        }
        if rest.starts_with("<!") {
            bail!("it has a <!DOCTYPE or <![CDATA[, which a glyph may not");
        }
        let gt = rest.find('>').ok_or_else(|| anyhow::anyhow!("a tag is not closed"))?;
        let tag = &rest[1..gt];
        rest = &rest[gt + 1..];
        if let Some(name) = tag.strip_prefix('/') {
            let name = name.trim();
            if open.pop() != Some(name) {
                bail!("</{name}> closes a tag that is not open");
            }
            out.push_str(&format!("</{name}>"));
            continue;
        }
        let (tag, closed) = match tag.strip_suffix('/') {
            Some(t) => (t, true),
            None => (tag, false),
        };
        let name_end = tag.find(|c: char| c.is_whitespace()).unwrap_or(tag.len());
        let name = &tag[..name_end];
        if !GLYPH_TAGS.contains(&name) {
            bail!("it has a <{name}>; a glyph may have only {GLYPH_TAGS:?}");
        }
        if open.is_empty() {
            if name != "svg" {
                bail!("it does not start with <svg>");
            }
            roots += 1;
            if roots > 1 {
                bail!("it has two <svg>s");
            }
        } else if name == "svg" {
            bail!("it has an <svg> inside another");
        }
        out.push('<');
        out.push_str(name);
        let mut view_box = false;
        for (attr, value) in attributes(&tag[name_end..])? {
            if attr.starts_with("on") || !GLYPH_ATTRS.contains(&attr) {
                bail!("<{name}> has {attr}=, which a glyph may not have");
            }
            if value.contains(['<', '>', '&']) || value.to_ascii_lowercase().contains("url(") || value.to_ascii_lowercase().contains("script") {
                bail!("<{name}>'s {attr} has {value:?}, which a glyph may not have");
            }
            if attr == "transform" && !value.chars().all(|c| c.is_ascii_alphanumeric() || " ,.-()".contains(c)) {
                bail!("<{name}>'s transform is not numbers and matrix, translate, rotate or scale");
            }
            if attr != "transform"
                && attr != "fill"
                && attr != "stroke"
                && attr != "xmlns"
                && !value.chars().all(|c| c.is_ascii_alphanumeric() || " ,.-+#%".contains(c))
            {
                bail!("<{name}>'s {attr} has {value:?}, which a glyph may not have");
            }
            match attr {
                // The app sizes it; it never needs its own.
                "width" | "height" if name == "svg" => continue,
                "xmlns" => continue,
                "viewBox" => view_box = true,
                _ => {}
            }
            let value = if (attr == "fill" || attr == "stroke") && value.trim() != "none" { "currentColor" } else { value };
            out.push_str(&format!(" {attr}=\"{value}\""));
        }
        if name == "svg" {
            if !view_box {
                bail!("its <svg> has no viewBox");
            }
            out.push_str(" xmlns=\"http://www.w3.org/2000/svg\"");
        }
        if closed {
            out.push_str("/>");
        } else {
            out.push('>');
            open.push(name);
        }
    }
    if roots == 0 {
        bail!("it is not an SVG");
    }
    if let Some(name) = open.last() {
        bail!("<{name}> is not closed");
    }
    Ok(out)
}

/// A tag's attributes: `name="value"` or `name='value'`, separated by white space.
fn attributes(mut text: &str) -> Result<Vec<(&str, &str)>> {
    let mut out = Vec::new();
    loop {
        text = text.trim_start();
        if text.is_empty() {
            return Ok(out);
        }
        let eq = text.find('=').ok_or_else(|| anyhow::anyhow!("an attribute has no value: {text:?}"))?;
        let attr = text[..eq].trim();
        if attr.is_empty() || attr.contains(char::is_whitespace) || attr.contains(':') {
            bail!("{attr:?} is not an attribute a glyph may have");
        }
        let after = text[eq + 1..].trim_start();
        let quote = after.chars().next().filter(|c| *c == '"' || *c == '\'').ok_or_else(|| anyhow::anyhow!("{attr}'s value is not in quotes"))?;
        let end = after[1..].find(quote).ok_or_else(|| anyhow::anyhow!("{attr}'s value is not closed"))?;
        out.push((attr, &after[1..1 + end]));
        text = &after[end + 2..];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAYOUT: &str = r#"
[head]
picture = "{cover}"
title = "{title}"
note = "{artist}"
empty = "Nothing is playing."
tab = "bar"

[[mode]]
id = "studio"
root = "show"
when = "{place.studio}"

[[mode]]
id = "full"
root = "main"

[[element]]
id = "show"
kind = "row"

[[element]]
id = "show-title"
kind = "text"
in = "show"
text = "{title}"

[[element]]
id = "main"
kind = "column"
gap = 1
pad = 1

[[element]]
id = "top"
kind = "row"
in = "main"
gap = 1
align = "center"

[[element]]
id = "cover"
kind = "picture"
in = "top"
source = "{cover}"
round = "small"

[[element]]
id = "title"
kind = "text"
in = "top"
text = "{title}"
weight = "bold"
grow = 1
lines = 1

[[element]]
id = "queue-button"
kind = "button"
in = "top"
glyph = "ui/queue.svg"
look = "glyph"
label = "Show the queue"
action = "toggle:queue"

[[element]]
id = "time"
kind = "timeline"
in = "main"
at = "{position}"
length = "{length}"
moving = "{playing}"
wave = "{peaks}"
action = "seek"
enabled = "{grant.seek}"

[[element]]
id = "queue"
kind = "list"
in = "main"
items = "{queue}"
pick = "jump"
reorder = "reorder"
value = "{item.item}"
enabled = "{grant.order}"

[[element]]
id = "row"
kind = "row"
in = "queue"

[[element]]
id = "row-title"
kind = "text"
in = "row"
text = "{item.title} · {item.artist}"
tone = "subtle"

[[element]]
id = "bar"
kind = "row"

[[element]]
id = "bar-title"
kind = "text"
in = "bar"
text = "Now: {title}"
"#;

    fn names() -> Names<'static> {
        Names { settings: vec!["queue"], switches: vec!["queue"], grants: vec!["seek", "order"] }
    }

    fn has(path: &str) -> bool {
        path == "ui/queue.svg"
    }

    #[test]
    fn a_layout_reads() {
        let l = Layout::parse(LAYOUT, &names(), &has).unwrap();
        assert_eq!(l.mode.len(), 2);
        let head = l.head.as_ref().unwrap();
        assert_eq!((head.picture.as_deref(), head.title.as_str(), head.tab.as_deref()), (Some("{cover}"), "{title}", Some("bar")));
        assert_eq!(l.element.len(), 13);
        // A row is drawn only if a mode or the head's tab names it.
        let plain = LAYOUT.replacen("tab = \"bar\"\n", "", 1).replacen("[head]", "[head]\nglyph = \"ui/queue.svg\"", 1).replacen("picture = \"{cover}\"\n", "", 1);
        assert!(Layout::parse(&plain, &names(), &has).unwrap_err().to_string().contains("bar is in nothing"));
        assert_eq!(l.files(), vec!["ui/queue.svg"]);
    }

    #[test]
    fn layout_mistakes_are_refused() {
        let bad = |from: &str, to: &str| {
            let text = LAYOUT.replacen(from, to, 1);
            assert_ne!(text, LAYOUT, "{from} is not in the example");
            Layout::parse(&text, &names(), &has).unwrap_err().to_string()
        };
        assert!(bad("in = \"main\"\ngap = 1", "in = \"nowhere\"\ngap = 1").contains("not an element before it"));
        assert!(bad("round = \"small\"", "round = \"small\"\ngap = 2").contains("has no gap"));
        assert!(bad("text = \"{title}\"", "text = \"{title\"").contains("no }"));
        assert!(bad("enabled = \"{grant.seek}\"", "enabled = \"{grant.skip}\"").contains("grant"));
        assert!(bad("action = \"toggle:queue\"", "action = \"toggle:volume\"").contains("switches"));
        assert!(bad("action = \"toggle:queue\"", "action = \"open:Not A Name\"").contains("opens what a name reads"));
        assert!(bad("glyph = \"ui/queue.svg\"", "glyph = \"ui/missing.svg\"").contains("not in the plugin"));
        assert!(bad("label = \"Show the queue\"\n", "").contains("label"));
        assert!(bad("text = \"Now: {title}\"", "text = \"Now: {item.title}\"").contains("not inside a list"));
        assert!(bad("when = \"{place.studio}\"\n", "").contains("no when"));
        // Making a widget smaller is the app's: a mode cannot be a tab, and the head's tab is one row.
        assert!(bad("root = \"main\"\n", "root = \"main\"\ntab = true\n").contains("tab"));
        assert!(bad("tab = \"bar\"", "tab = \"main\"").contains("has to be a row"));
        assert!(bad("tab = \"bar\"", "tab = \"nothing\"").contains("not an element"));
        assert!(bad("title = \"{title}\"", "title = \"{title\"").contains("the head's title"));
        assert!(bad("picture = \"{cover}\"", "picture = \"{cover}\"\nglyph = \"ui/queue.svg\"").contains("one of them"));
        assert!(bad("picture = \"{cover}\"", "picture = \"ui/missing.png\"").contains("not in the plugin"));
        // What sits beside the head's picture is an element in nothing that nothing else draws.
        assert!(bad("tab = \"bar\"", "tab = \"bar\"\nbeside = \"nothing\"").contains("not an element"));
        assert!(bad("tab = \"bar\"", "tab = \"bar\"\nbeside = \"bar\"").contains("drawn elsewhere"));
        assert!(bad("tab = \"bar\"", "tab = \"bar\"\nbeside = \"main\"").contains("drawn elsewhere"));
        assert!(bad("id = \"bar\"\nkind = \"row\"\n", "id = \"bar\"\nkind = \"row\"\nin = \"main\"\n").contains("inside another"));
        assert!(bad("lines = 1", "lines = 9").contains("outside"));
        assert!(bad("weight = \"bold\"", "weight = \"bold\"\ncolor = \"#fff\"").contains("color"));
        assert!(bad("when = \"{place.studio}\"", "when = \"{place.stage}\"").contains("place"));
        assert!(bad("wave = \"{peaks}\"", "wave = \"{peaks}\"\ntrack = \"{setting.wave}\"").contains("settings"));
        assert!(bad("text = \"Now: {title}\"", "text = \"Now: {title}\"\nelapsed = \"{playing}\"").contains("elapsed"));
    }

    #[test]
    fn a_place_and_what_a_timeline_shows_are_bindings() {
        let text = LAYOUT
            .replacen("wave = \"{peaks}\"", "wave = \"{peaks}\"\ntrack = \"{!setting.queue}\"\nelapsed = \"{place.chat}\"\ntotal = \"{playing}\"", 1);
        let l = Layout::parse(&text, &names(), &has).unwrap();
        let time = l.element.iter().find(|e| e.id == "time").unwrap();
        assert_eq!((time.track.as_deref(), time.elapsed.as_deref(), time.total.as_deref()), (Some("{!setting.queue}"), Some("{place.chat}"), Some("{playing}")));
    }

    #[test]
    fn glyphs_are_rewritten_safe_and_colorless() {
        let ok = br##"<?xml version="1.0"?><!-- play --><svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24"><path d="M8 5v14l11-7z" fill="#e0def4"/><g stroke="red" fill="none"><circle cx="12" cy="12" r="10"/></g></svg>"##;
        let g = glyph(ok).unwrap();
        assert_eq!(
            g,
            r#"<svg viewBox="0 0 24 24" xmlns="http://www.w3.org/2000/svg"><path d="M8 5v14l11-7z" fill="currentColor"/><g stroke="currentColor" fill="none"><circle cx="12" cy="12" r="10"/></g></svg>"#
        );
        for bad in [
            &br#"<svg viewBox="0 0 1 1"><script>alert(1)</script></svg>"#[..],
            br#"<svg viewBox="0 0 1 1" onload="x()"></svg>"#,
            br#"<svg viewBox="0 0 1 1"><image href="a.png"/></svg>"#,
            br#"<svg viewBox="0 0 1 1"><path d="M0 0" fill="url(#a)"/></svg>"#,
            br#"<svg viewBox="0 0 1 1"><path style="fill:red"/></svg>"#,
            br#"<!DOCTYPE svg><svg viewBox="0 0 1 1"></svg>"#,
            br#"<svg><path d="M0 0"/></svg>"#,
            br#"<svg viewBox="0 0 1 1"><path d="M0 0"></svg>"#,
            br#"<svg viewBox="0 0 1 1"><path xlink:href="x"/></svg>"#,
        ] {
            assert!(glyph(bad).is_err(), "{}", String::from_utf8_lossy(bad));
        }
    }

    #[test]
    fn pictures_are_png_or_jpeg() {
        assert_eq!(picture(b"\x89PNG\r\n\x1a\nrest").unwrap(), "image/png");
        assert_eq!(picture(&[0xff, 0xd8, 0xff, 0xe0]).unwrap(), "image/jpeg");
        assert!(picture(b"GIF89a").is_err());
    }
}
