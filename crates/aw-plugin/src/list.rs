//! A list a plugin declares (`[[plugin.list]]`): rows the user adds and removes in the
//! plugin's window, each with the same fields. The plugin says what a row is made of;
//! the app draws the rows, keeps them, and hands them to the plugin's module. A plugin
//! never draws its own page.
//!
//! A field is text, a choice, a slider, a switch, or a pick of something in the Studio
//! (a layer, an effect on a layer, a scene, an audio source). A field can be shown only
//! while a choice in the same row has certain values (`when`), so a row asks only for
//! what its other answers make use of.

use std::collections::{BTreeMap, HashSet};

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

/// A plugin has at most this many lists, a list this many fields and rows.
pub const MOST_LISTS: usize = 2;
pub const MOST_FIELDS: usize = 14;
pub const MOST_ROWS: usize = 64;
/// A text field holds at most this many characters, whatever it asks for.
pub const MOST_TEXT: usize = 200;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct List {
    pub key: String,
    pub name: String,
    /// One sentence shown under its name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub about: Option<String>,
    /// What one row is called on the button that adds one ("Add a command").
    pub row: String,
    /// The most rows it takes.
    pub max: usize,
    pub field: Vec<Field>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FieldKind {
    Text,
    Choice,
    Slider,
    Switch,
    /// Something in the Studio, picked from what is there (`pick` says what).
    Studio,
}

/// What a `studio` field picks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Pick {
    Layer,
    Effect,
    Scene,
    AudioSource,
}

/// Shows a field only while a choice field of the same row is at one of `is`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct When {
    pub field: String,
    pub is: Vec<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Field {
    pub key: String,
    pub name: String,
    pub kind: FieldKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub about: Option<String>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pick: Option<Pick>,
    /// A text field's longest text, in characters (120 unless said).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub most: Option<usize>,
    /// What an empty text field shows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<When>,
    /// What a new row starts with: a number for a choice, slider or switch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<f32>,
    /// What a new row's text field starts with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_text: Option<String>,
}

/// One row: a value for each field, by its key.
pub type Row = Map<String, Value>;

fn key_ok(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 32
        && key.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

impl Field {
    fn longest(&self) -> usize {
        self.most.unwrap_or(120).min(MOST_TEXT)
    }

    /// What a new row has for this field.
    pub fn start(&self) -> Value {
        match self.kind {
            FieldKind::Text => json!(self.default_text.clone().unwrap_or_default()),
            FieldKind::Studio => Value::Null,
            _ => json!(self.default.unwrap_or(match self.kind {
                FieldKind::Slider => self.min.unwrap_or(0.0),
                _ => 0.0,
            })),
        }
    }

    /// `value` made one this field can hold; anything else becomes what a new row has.
    pub fn fit(&self, value: Option<&Value>) -> Value {
        let number = value.and_then(Value::as_f64).map(|n| n as f32).filter(|n| n.is_finite());
        match self.kind {
            FieldKind::Text => match value.and_then(Value::as_str) {
                Some(text) => {
                    let one_line: String = text.chars().filter(|c| !c.is_control()).take(self.longest()).collect();
                    json!(one_line)
                }
                None => self.start(),
            },
            FieldKind::Slider => match number {
                Some(n) => json!(n.clamp(self.min.unwrap_or(0.0), self.max.unwrap_or(1.0))),
                None => self.start(),
            },
            FieldKind::Switch => match number {
                Some(n) => json!(if n >= 0.5 { 1.0 } else { 0.0 }),
                None => self.start(),
            },
            FieldKind::Choice => match number {
                Some(n) => {
                    let last = self.choices.as_ref().map_or(0, |c| c.len().saturating_sub(1)) as f32;
                    json!(n.round().clamp(0.0, last))
                }
                None => self.start(),
            },
            // What was picked, by the Studio's own ids, with its name as it was when
            // picked (for showing it while the Studio is closed). Nothing else is kept.
            FieldKind::Studio => {
                let Some(picked) = value.and_then(Value::as_object) else {
                    return Value::Null;
                };
                let mut kept = Map::new();
                for id in ["scene", "layer", "effect", "source"] {
                    if let Some(n) = picked.get(id).and_then(Value::as_u64) {
                        kept.insert(id.into(), json!(n));
                    }
                }
                if let Some(name) = picked.get("name").and_then(Value::as_str) {
                    kept.insert("name".into(), json!(name.chars().filter(|c| !c.is_control()).take(80).collect::<String>()));
                }
                let needs: &[&str] = match self.pick {
                    Some(Pick::Scene) => &["scene"],
                    Some(Pick::Layer) => &["scene", "layer"],
                    Some(Pick::Effect) => &["scene", "layer", "effect"],
                    Some(Pick::AudioSource) => &["source"],
                    None => &[],
                };
                if needs.iter().all(|k| kept.contains_key(*k)) { Value::Object(kept) } else { Value::Null }
            }
        }
    }
}

impl List {
    /// A row as a new one starts.
    pub fn new_row(&self) -> Row {
        self.field.iter().map(|f| (f.key.clone(), f.start())).collect()
    }

    /// Rows made ones this list can hold: no more than it takes, each with exactly its
    /// fields, each value one its field can hold.
    pub fn fit(&self, rows: &[Value]) -> Vec<Row> {
        rows.iter()
            .take(self.max.min(MOST_ROWS))
            .map(|row| self.field.iter().map(|f| (f.key.clone(), f.fit(row.get(&f.key)))).collect())
            .collect()
    }
}

/// Checks a plugin's lists as its manifest is read.
pub fn check(lists: &[List]) -> Result<()> {
    if lists.len() > MOST_LISTS {
        bail!("it has more than {MOST_LISTS} lists");
    }
    let mut keys = HashSet::new();
    for list in lists {
        let l = &list.key;
        if !key_ok(l) {
            bail!("the list key {l:?} is not a-z, 0-9 and _");
        }
        if !keys.insert(l.as_str()) {
            bail!("two lists have the key {l}");
        }
        if list.name.trim().is_empty() || list.row.trim().is_empty() {
            bail!("the list {l} needs a name, and a name for one row");
        }
        if list.max == 0 || list.max > MOST_ROWS {
            bail!("the list {l} takes {} rows, outside 1 to {MOST_ROWS}", list.max);
        }
        if list.field.is_empty() || list.field.len() > MOST_FIELDS {
            bail!("the list {l} has {} fields, outside 1 to {MOST_FIELDS}", list.field.len());
        }
        let mut fields: BTreeMap<&str, &Field> = BTreeMap::new();
        for f in &list.field {
            let k = &f.key;
            if !key_ok(k) {
                bail!("{l}: the field key {k:?} is not a-z, 0-9 and _");
            }
            if f.name.trim().is_empty() {
                bail!("{l}: the field {k} has no name");
            }
            let only = |what: &str, there: bool, kind: &str| -> Result<()> {
                if there {
                    bail!("{l}: the field {k} is not a {kind}, so it has no {what}");
                }
                Ok(())
            };
            let slider = f.kind == FieldKind::Slider;
            only("min", f.min.is_some() && !slider, "slider")?;
            only("max", f.max.is_some() && !slider, "slider")?;
            only("step", f.step.is_some() && !slider, "slider")?;
            only("unit", f.unit.is_some() && !slider, "slider")?;
            only("choices", f.choices.is_some() && f.kind != FieldKind::Choice, "choice")?;
            only("pick", f.pick.is_some() && f.kind != FieldKind::Studio, "studio field")?;
            let text = f.kind == FieldKind::Text;
            only("most", f.most.is_some() && !text, "text field")?;
            only("hint", f.hint.is_some() && !text, "text field")?;
            only("default_text", f.default_text.is_some() && !text, "text field")?;
            only("default", f.default.is_some() && (text || f.kind == FieldKind::Studio), "number")?;
            match f.kind {
                FieldKind::Text => {
                    if f.most.is_some_and(|m| m == 0 || m > MOST_TEXT) {
                        bail!("{l}: the text field {k} takes 1 to {MOST_TEXT} characters at most");
                    }
                    if f.default_text.as_ref().is_some_and(|t| t.chars().count() > f.longest()) {
                        bail!("{l}: the text field {k} starts with more than it takes");
                    }
                }
                FieldKind::Slider => {
                    let (Some(min), Some(max)) = (f.min, f.max) else {
                        bail!("{l}: the slider {k} needs min and max");
                    };
                    if !(min.is_finite() && max.is_finite() && min < max) {
                        bail!("{l}: the slider {k} has min {min} and max {max}");
                    }
                    if f.default.is_some_and(|d| !(min..=max).contains(&d)) {
                        bail!("{l}: the slider {k} starts outside {min} to {max}");
                    }
                    if f.step.is_some_and(|x| !(x > 0.0 && x <= max - min)) {
                        bail!("{l}: the slider {k} has a step that does not fit");
                    }
                }
                FieldKind::Switch => {
                    if f.default.is_some_and(|d| d != 0.0 && d != 1.0) {
                        bail!("{l}: the switch {k} starts at something other than 0 or 1");
                    }
                }
                FieldKind::Choice => {
                    let n = f.choices.as_ref().map_or(0, Vec::len);
                    if n < 2 || f.choices.iter().flatten().any(|c| c.trim().is_empty()) {
                        bail!("{l}: the choice {k} needs two or more choices with names");
                    }
                    if f.default.is_some_and(|d| d.fract() != 0.0 || d < 0.0 || d as usize >= n) {
                        bail!("{l}: the choice {k} starts at something that is not one of its choices");
                    }
                }
                FieldKind::Studio => {
                    if f.pick.is_none() {
                        bail!("{l}: the studio field {k} does not say what it picks (pick = ...)");
                    }
                }
            }
            if let Some(when) = &f.when {
                // Only a field already declared: a row reads top to bottom.
                let Some(other) = fields.get(when.field.as_str()) else {
                    bail!("{l}: the field {k} is shown by {:?}, which is not a field before it", when.field);
                };
                let n = other.choices.as_ref().map_or(0, Vec::len) as u32;
                if other.kind != FieldKind::Choice || when.is.is_empty() || when.is.iter().any(|v| *v >= n) {
                    bail!("{l}: the field {k} is shown by {}, which must be a choice, at values it has", when.field);
                }
            }
            if fields.insert(k.as_str(), f).is_some() {
                bail!("{l} has two fields with the key {k}");
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list() -> List {
        toml::from_str(
            r#"
key = "commands"
name = "Commands"
row = "command"
max = 3

[[field]]
key = "trigger"
name = "Trigger"
kind = "text"
most = 10
hint = "hype"

[[field]]
key = "action"
name = "Does"
kind = "choice"
choices = ["Replies", "Shows a source", "Switches scene"]

[[field]]
key = "layer"
name = "Source"
kind = "studio"
pick = "layer"
when = { field = "action", is = [1] }

[[field]]
key = "cooldown"
name = "Wait"
kind = "slider"
min = 0
max = 600
default = 5

[[field]]
key = "on"
name = "On"
kind = "switch"
default = 1
"#,
        )
        .unwrap()
    }

    #[test]
    fn a_list_reads_and_checks() {
        let l = list();
        check(std::slice::from_ref(&l)).unwrap();
        assert_eq!(
            Value::Object(l.new_row()),
            json!({"trigger": "", "action": 0.0, "layer": null, "cooldown": 5.0, "on": 1.0})
        );
        let refuse = |change: &dyn Fn(&mut List)| {
            let mut bad = list();
            change(&mut bad);
            assert!(check(&[bad]).is_err());
        };
        refuse(&|l| l.max = 0);
        refuse(&|l| l.max = MOST_ROWS + 1);
        refuse(&|l| l.field.clear());
        refuse(&|l| l.key = "Bad Key".into());
        refuse(&|l| l.field[1].key = "trigger".into());
        refuse(&|l| l.field[0].min = Some(1.0));
        refuse(&|l| l.field[0].most = Some(MOST_TEXT + 1));
        refuse(&|l| l.field[1].choices = Some(vec!["one".into()]));
        refuse(&|l| l.field[2].pick = None);
        refuse(&|l| l.field[2].when = Some(When { field: "cooldown".into(), is: vec![0] }));
        refuse(&|l| l.field[2].when = Some(When { field: "action".into(), is: vec![3] }));
        refuse(&|l| l.field[2].when = Some(When { field: "on".into(), is: vec![0] }));
        refuse(&|l| l.field[3].default = Some(601.0));
        refuse(&|l| l.field[4].default = Some(0.5));
        assert!(check(&[list(), list()]).is_err());
        let mut many = vec![list(); MOST_LISTS + 1];
        for (i, l) in many.iter_mut().enumerate() {
            l.key = format!("l{i}");
        }
        assert!(check(&many).is_err());
    }

    #[test]
    fn rows_are_made_to_fit() {
        let l = list();
        let rows = l.fit(&[
            json!({"trigger": "a very long trigger\nindeed", "action": 9, "cooldown": -4, "on": 0.7,
                "layer": {"scene": 1, "layer": 4, "name": "Cam", "path": "C:\\x"}, "extra": true}),
            json!({"trigger": 5, "action": "x", "layer": {"scene": 1}, "on": null}),
            json!("not a row"),
            json!({}),
        ]);
        // No more rows than the list takes.
        assert_eq!(rows.len(), 3);
        assert_eq!(
            Value::Object(rows[0].clone()),
            json!({"trigger": "a very lon", "action": 2.0, "cooldown": 0.0, "on": 1.0,
                "layer": {"scene": 1, "layer": 4, "name": "Cam"}})
        );
        // What does not fit becomes what a new row has; a pick missing a part is no pick.
        assert_eq!(Value::Object(rows[1].clone()), Value::Object(l.new_row()));
        assert_eq!(Value::Object(rows[2].clone()), Value::Object(l.new_row()));
    }
}
