//! The revisions of a map: one file each in `history/<map>/`, named by number.
//! Each holds the whole spec, so any of them can be restored on its own.

use crate::spec::{MapSpec, to_json, write_whole};
use anyhow::{Context, Result, ensure};
use chrono::{Local, SecondsFormat};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{fmt::Write, fs, path::PathBuf};

const LONGEST_LABEL: usize = 100;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Revision {
    /// When it last changed: local time, with its offset.
    pub time: String,
    /// The change it is part of, in a few words.
    pub label: String,
    /// Whether the next change joins it if that has the same label.
    pub open: bool,
    pub spec: MapSpec,
}

impl Revision {
    pub fn new(label: &str, open: bool, spec: &MapSpec) -> Self {
        Self {
            time: Local::now().to_rfc3339_opts(SecondsFormat::Secs, false),
            label: label.to_string(),
            open,
            spec: spec.clone(),
        }
    }

    /// Such as `revision 3 (2026-12-29 22:10, "add village")`.
    pub fn title(&self, number: u32) -> String {
        let time: String = self.time.chars().take(16).collect();
        format!(
            "revision {number} ({}, {:?})",
            time.replace('T', " "),
            self.label
        )
    }
}

/// A label without spaces around it, if it is fit to be one.
pub fn check_label(label: &str) -> Result<&str> {
    let label = label.trim();
    ensure!(
        !label.is_empty(),
        "label is empty; say in a few words what the change is for"
    );
    ensure!(
        label.chars().count() <= LONGEST_LABEL && !label.contains(char::is_control),
        "a label is one line of at most {LONGEST_LABEL} characters"
    );
    Ok(label)
}

/// The revisions of one map.
pub struct History {
    folder: PathBuf,
}

impl History {
    pub fn new(folder: PathBuf) -> Self {
        Self { folder }
    }

    /// The numbers of all revisions, oldest first.
    pub fn numbers(&self) -> Result<Vec<u32>> {
        if !self.folder.exists() {
            return Ok(vec![]);
        }
        let entries = fs::read_dir(&self.folder)
            .with_context(|| format!("reading {}", self.folder.display()))?;
        let mut numbers = vec![];
        for entry in entries {
            let name = entry?.file_name();
            let number = name.to_str().and_then(|n| n.strip_suffix(".json"));
            numbers.extend(number.and_then(|n| n.parse::<u32>().ok()));
        }
        numbers.sort_unstable();
        Ok(numbers)
    }

    pub fn get(&self, number: u32) -> Result<Revision> {
        let path = self.path(number);
        if !path.exists() {
            let numbers = self.numbers()?;
            let has = match (numbers.first(), numbers.last()) {
                (Some(first), Some(last)) => format!("they run from {first} to {last}"),
                _ => "there are none yet".to_string(),
            };
            anyhow::bail!("there is no revision {number}; {has}");
        }
        let reading = || format!("reading {}", path.display());
        let text = fs::read_to_string(&path).with_context(reading)?;
        serde_json::from_str(&text).with_context(reading)
    }

    pub fn latest(&self) -> Result<Option<(u32, Revision)>> {
        match self.numbers()?.last() {
            Some(number) => Ok(Some((*number, self.get(*number)?))),
            None => Ok(None),
        }
    }

    /// Saves a new revision and returns its number.
    pub fn add(&self, revision: &Revision) -> Result<u32> {
        let number = self.numbers()?.last().map_or(1, |n| n + 1);
        self.write(number, revision)?;
        Ok(number)
    }

    /// Like `add`, but a change with the label of the one before it becomes
    /// part of that revision.
    pub fn add_or_join(&self, revision: &Revision) -> Result<u32> {
        match self.latest()? {
            Some((number, latest)) if latest.open && latest.label == revision.label => {
                self.write(number, revision)?;
                Ok(number)
            }
            _ => self.add(revision),
        }
    }

    fn path(&self, number: u32) -> PathBuf {
        self.folder.join(format!("{number}.json"))
    }

    fn write(&self, number: u32, revision: &Revision) -> Result<()> {
        fs::create_dir_all(&self.folder)
            .with_context(|| format!("making {}", self.folder.display()))?;
        write_whole(&self.path(number), &(to_json(revision)? + "\n"))
    }
}

/// What it takes to get from one state of a map to another.
#[derive(Debug, Default, PartialEq)]
pub struct Difference {
    /// Changed settings of the map itself: the field, and its values.
    pub settings: Vec<(String, String)>,
    /// Ids, with the feature and, unless it is at the end, its place.
    pub added: Vec<(String, String)>,
    pub removed: Vec<(String, String)>,
    /// Ids, with the changed fields and their values.
    pub changed: Vec<(String, Vec<(String, String)>)>,
    /// Ids of features that now apply earlier or later, with their places.
    pub moved: Vec<(String, String)>,
}

impl Difference {
    pub fn between(old: &MapSpec, new: &MapSpec) -> Result<Self> {
        let mut out = Self {
            settings: settings(old, new)?,
            ..Self::default()
        };
        for (id, feature) in &old.features {
            match new.features.get(id) {
                None => out.removed.push((id.clone(), json(feature)?)),
                Some(now) if now != feature => {
                    out.changed.push((id.clone(), fields(feature, now)?))
                }
                Some(_) => {}
            }
        }
        let last_kept = new
            .features
            .keys()
            .rposition(|id| old.features.contains_key(id));
        for (i, (id, feature)) in new.features.iter().enumerate() {
            if !old.features.contains_key(id) {
                let place = if last_kept.is_some_and(|last| i < last) {
                    format!("{}: ", place(new, id))
                } else {
                    String::new()
                };
                out.added.push((id.clone(), place + &json(feature)?));
            }
        }
        for id in moved(old, new) {
            let places = format!("was {}, now {}", place(old, id), place(new, id));
            out.moved.push((id.to_string(), places));
        }
        Ok(out)
    }

    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// One line that names what is different.
    pub fn brief(&self) -> String {
        fn names<T>(list: &[(String, T)], show: impl Fn(&(String, T)) -> String) -> String {
            let mut out: Vec<String> = list.iter().take(5).map(show).collect();
            if list.len() > 5 {
                out.push(format!("{} more", list.len() - 5));
            }
            out.join(", ")
        }
        let mut parts = vec![];
        for (verb, list) in [
            ("map settings", &self.settings),
            ("added", &self.added),
            ("removed", &self.removed),
        ] {
            if !list.is_empty() {
                parts.push(format!("{verb} {}", names(list, |(id, _)| id.clone())));
            }
        }
        if !self.changed.is_empty() {
            let list = names(&self.changed, |(id, fields)| {
                let mut fields: Vec<&str> = fields.iter().map(|(f, _)| f.as_str()).collect();
                fields.dedup();
                format!("{id} ({})", fields.join(", "))
            });
            parts.push(format!("changed {list}"));
        }
        if !self.moved.is_empty() {
            parts.push(format!(
                "reordered {}",
                names(&self.moved, |(id, _)| id.clone())
            ));
        }
        if parts.is_empty() {
            return "no difference".to_string();
        }
        parts.join("; ")
    }

    /// Everything that is different, with the values.
    pub fn full(&self) -> Result<String> {
        if self.is_empty() {
            return Ok("No difference.".to_string());
        }
        let mut out = String::new();
        for (title, list) in [
            ("Map settings", &self.settings),
            ("Added", &self.added),
            ("Removed", &self.removed),
        ] {
            if !list.is_empty() {
                writeln!(out, "{title}:")?;
                for (name, text) in list {
                    writeln!(out, "  {name}: {text}")?;
                }
            }
        }
        if !self.changed.is_empty() {
            writeln!(out, "Changed:")?;
            for (id, fields) in &self.changed {
                writeln!(out, "  {id}")?;
                for (field, values) in fields {
                    writeln!(out, "    {field}: {values}")?;
                }
            }
        }
        if !self.moved.is_empty() {
            writeln!(out, "Reordered:")?;
            for (id, places) in &self.moved {
                writeln!(out, "  {id}: {places}")?;
            }
        }
        Ok(out.trim_end().to_string())
    }
}

fn json(value: &impl Serialize) -> Result<String> {
    Ok(serde_json::to_string(value)?)
}

fn settings(old: &MapSpec, new: &MapSpec) -> Result<Vec<(String, String)>> {
    let bare = |spec: &MapSpec| {
        let mut spec = spec.clone();
        spec.features.clear();
        // Only counts ids, and never goes back.
        spec.last_feature = 0;
        spec
    };
    fields(&bare(old), &bare(new))
}

/// The fields that differ, with both values. A field that isn't there has its
/// default value.
fn fields(old: &impl Serialize, new: &impl Serialize) -> Result<Vec<(String, String)>> {
    let (old, new) = (serde_json::to_value(old)?, serde_json::to_value(new)?);
    let mut out = vec![];
    for name in keys(&old, &new) {
        match (old.get(name), new.get(name)) {
            (a, b) if a == b => {}
            // What was changed by hand in a scatter: one line for each thing.
            (a, b) if name == "changes" => {
                let none = Value::Null;
                let (a, b) = (a.unwrap_or(&none), b.unwrap_or(&none));
                for key in keys(a, b) {
                    if a.get(key) != b.get(key) {
                        let values = values(a.get(key), b.get(key), "unchanged");
                        out.push((name.to_string(), format!("{key} {values}")));
                    }
                }
            }
            (a, b) => out.push((name.to_string(), values(a, b, "default"))),
        }
    }
    Ok(out)
}

/// The keys of two objects, each once.
fn keys<'a>(a: &'a Value, b: &'a Value) -> Vec<&'a str> {
    let all = [a, b].into_iter().filter_map(Value::as_object);
    let mut out: Vec<&str> = all.flat_map(|o| o.keys()).map(String::as_str).collect();
    out.sort_unstable();
    out.dedup();
    out
}

fn values(old: Option<&Value>, new: Option<&Value>, missing: &str) -> String {
    // Lists of ids can be long, so say only what came and went.
    let list = |v: Option<&Value>| -> Option<Vec<String>> {
        let Some(v) = v else { return Some(vec![]) };
        let items = v.as_array()?.iter();
        items.map(|i| i.as_str().map(String::from)).collect()
    };
    if let (Some(a), Some(b)) = (list(old), list(new)) {
        let only = |a: &[String], b: &[String]| -> Vec<String> {
            a.iter().filter(|i| !b.contains(i)).cloned().collect()
        };
        let mut parts = vec![];
        for (verb, items) in [("lost", only(&a, &b)), ("gained", only(&b, &a))] {
            if !items.is_empty() {
                parts.push(format!("{verb} {}", items.join(", ")));
            }
        }
        if !parts.is_empty() {
            return parts.join("; ");
        }
    }
    let show = |v: Option<&Value>| v.map_or(missing.to_string(), Value::to_string);
    format!("{} -> {}", show(old), show(new))
}

fn place(spec: &MapSpec, id: &str) -> String {
    let before = spec
        .features
        .get_index_of(id)
        .and_then(|i| i.checked_sub(1));
    match before.and_then(|i| spec.features.get_index(i)) {
        Some((other, _)) => format!("after {other}"),
        None => "first".to_string(),
    }
}

/// The fewest features that have to move to get from the old order to the new.
fn moved<'a>(old: &MapSpec, new: &'a MapSpec) -> Vec<&'a str> {
    let kept: Vec<(&str, usize)> = new
        .features
        .keys()
        .filter_map(|id| Some((id.as_str(), old.features.get_index_of(id)?)))
        .collect();
    // For each one, the longest run ending there that kept its order, and the
    // one before it in that run.
    let mut runs: Vec<(usize, Option<usize>)> = vec![];
    for (i, (_, was)) in kept.iter().enumerate() {
        let before = (0..i)
            .filter(|&j| kept[j].1 < *was)
            .max_by_key(|&j| runs[j].0);
        runs.push((before.map_or(1, |j| runs[j].0 + 1), before));
    }
    let mut stays = vec![false; kept.len()];
    let mut next = (0..kept.len()).max_by_key(|&i| runs[i].0);
    while let Some(i) = next {
        stays[i] = true;
        next = runs[i].1;
    }
    kept.iter()
        .zip(stays)
        .filter(|(_, stays)| !stays)
        .map(|((id, _), _)| *id)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A folder of its own for one test, deleted afterwards.
    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let name = format!("wow-mapgen-{}-{name}", std::process::id());
            Self(std::env::temp_dir().join(name))
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn spec(features: Value) -> MapSpec {
        serde_json::from_value(json!({
            "id": 900, "name": "Test", "tiles": [[31, 33]], "last_feature": 9,
            "base_texture": "tileset/a.blp", "features": features
        }))
        .unwrap()
    }

    fn hill(height: f64) -> Value {
        json!({"kind": "hill", "at": [0, 0], "height": height, "radius": 50})
    }

    #[test]
    fn calls_in_a_row_with_one_label_are_one_revision() {
        let folder = Folder::new("labels");
        let history = History::new(folder.0.clone());
        assert!(history.latest().unwrap().is_none());
        let state = |h: f64| spec(json!({ "hill-1": hill(h) }));
        let save = |label, h| {
            let revision = Revision::new(label, true, &state(h));
            history.add_or_join(&revision).unwrap()
        };
        assert_eq!(save("hills", 1.0), 1);
        assert_eq!(save("hills", 2.0), 1);
        assert_eq!(save("village", 3.0), 2);
        assert_eq!(save("hills", 4.0), 3);
        // Something else in between, even with the same label, ends the row.
        let closed = Revision::new("hills", false, &state(5.0));
        assert_eq!(history.add(&closed).unwrap(), 4);
        assert_eq!(save("hills", 6.0), 5);
        assert_eq!(history.numbers().unwrap(), [1, 2, 3, 4, 5]);
        assert_eq!(history.get(1).unwrap().spec, state(2.0));
        let e = history.get(9).unwrap_err().to_string();
        assert!(e.contains("from 1 to 5"), "{e}");
    }

    #[test]
    fn revisions_sort_by_number() {
        let folder = Folder::new("numbers");
        let history = History::new(folder.0.clone());
        for _ in 0..11 {
            let revision = Revision::new("x", false, &spec(json!({})));
            history.add(&revision).unwrap();
        }
        assert_eq!(history.latest().unwrap().unwrap().0, 11);
    }

    #[test]
    fn labels_are_one_short_line() {
        assert_eq!(check_label(" add village ").unwrap(), "add village");
        for bad in ["", "  ", "a\nb", &"x".repeat(101)] {
            assert!(check_label(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn differences_name_the_values() {
        let old = spec(json!({"hill-1": hill(5.0), "hill-2": hill(6.0), "hill-3": hill(7.0)}));
        let mut new = spec(json!({"hill-1": hill(8.0), "hill-9": hill(1.0), "hill-3": hill(7.0)}));
        new.features.swap_indices(1, 2); // json! sorts them
        new.base_height = 4.0;
        new.last_feature = 10;
        let d = Difference::between(&old, &new).unwrap();
        assert_eq!(
            d.brief(),
            "map settings base_height; added hill-9; removed hill-2; changed hill-1 (height)"
        );
        let full = d.full().unwrap();
        for line in [
            "  base_height: 0.0 -> 4.0",
            "  hill-9: after hill-1: {\"kind\":\"hill\"",
            "  hill-2: {\"kind\":\"hill\"",
            "    height: 5.0 -> 8.0",
        ] {
            assert!(full.contains(line), "{line} is not in\n{full}");
        }
        assert!(Difference::between(&new, &new).unwrap().is_empty());
    }

    #[test]
    fn a_changed_order_is_a_difference() {
        let old = spec(json!({"hill-1": hill(1.0)}));
        let order = |ids: &[&str]| {
            let mut spec = old.clone();
            spec.features.clear();
            for id in ids {
                spec.features
                    .insert(id.to_string(), old.features["hill-1"].clone());
            }
            spec
        };
        let a = order(&["hill-1", "hill-2", "hill-3", "hill-4"]);
        let b = order(&["hill-4", "hill-1", "hill-2", "hill-3"]);
        assert!(a == b && !a.same(&b) && a.same(&a.clone()));
        let d = Difference::between(&a, &b).unwrap();
        assert_eq!(d.brief(), "reordered hill-4");
        assert!(
            d.full()
                .unwrap()
                .contains("hill-4: was after hill-3, now first")
        );
        // A feature that goes or comes doesn't move the rest.
        let c = order(&["hill-1", "hill-3", "hill-4", "hill-5"]);
        assert!(Difference::between(&a, &c).unwrap().moved.is_empty());
    }

    #[test]
    fn lists_of_ids_show_what_came_and_went() {
        let trees = |more: Value| {
            let mut all = json!({"kind": "scatter", "models": [{"model": "world/a.m2"}],
                                 "density": 5});
            let more = more.as_object().unwrap().clone();
            all.as_object_mut().unwrap().extend(more);
            spec(json!({ "scatter-1": all }))
        };
        let old = trees(json!({"allowed_on": ["level-2", "level-4"],
                               "changes": {"8.9": {"scale": 2.0}, "8.7": {"scale": 1.5}}}));
        let new = trees(json!({"allowed_on": ["water-8"], "spacing": 6,
                               "changes": {"8.7": {"scale": 1.5}}}));
        let full = Difference::between(&old, &new).unwrap().full().unwrap();
        for line in [
            "    allowed_on: lost level-2, level-4; gained water-8",
            "    spacing: default -> 6.0",
            "    changes: 8.9 {\"scale\":2.0} -> unchanged",
        ] {
            assert!(full.contains(line), "{line} is not in\n{full}");
        }
        assert!(!full.contains("8.7"));
    }
}
