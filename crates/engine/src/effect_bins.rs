//! Custom bins of the Effects panel: named lists of the effects, transitions and presets a person
//! uses, saved with their settings (not with a project).
//!
//! | command | does |
//! |---|---|
//! | `effects.bins.list` | the bins and what is in them |
//! | `effects.bins.create` | a new bin ("Custom Bin", numbered when the name is taken) |
//! | `effects.bins.rename` | rename a bin |
//! | `effects.bins.delete` | delete a bin; what it held stays in its own folder |
//! | `effects.bins.add` | put effects or presets into a bin, before `at` or at the end |
//! | `effects.bins.remove` | take one out |
//!
//! An item is written as the panel drags it: an effect id, `preset:<name>` for a saved preset, or
//! `lumetri:<name>` for a Color Grading preset. Like saved presets, bins are settings: they are not
//! part of a project's undo history.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::commands::{CommandSpec, always, bad, str_p, u64_p};
use crate::{EngineError, Result, Session};

/// Bins, and items in one, kept at most.
const MAX: usize = 500;
const MAX_NAME: usize = 100;
/// Prefix of a Color Grading preset's item.
pub const GRADING: &str = "lumetri:";
/// Prefix of a saved preset's item.
pub const PRESET: &str = "preset:";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EffectBinPrefs {
    pub bins: Vec<EffectBin>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EffectBin {
    /// Names the bin in commands; never reused while the bin exists.
    pub id: u64,
    pub name: String,
    pub items: Vec<String>,
}

fn spec(id: &'static str, label: &'static str, params: &'static str, run: fn(&mut Session, &Value) -> Result<Value>, journal: bool) -> CommandSpec {
    CommandSpec { id, label, menu: &[], shortcut: None, params, enabled: always, run, journal, named: crate::commands::NamedKeys::NONE }
}

pub(crate) fn commands() -> Vec<CommandSpec> {
    vec![
        spec("effects.bins.list", "List Effect Bins", "{}", |s, _| Ok(json!({"bins": s.prefs.effect_bins.bins})), false),
        spec("effects.bins.create", "New Custom Bin", r#"{"name":str?,"items":[str]?}"#, create, true),
        spec("effects.bins.rename", "Rename Custom Bin", r#"{"bin":id,"name":str}"#, rename, true),
        spec("effects.bins.delete", "Delete Custom Bin", r#"{"bin":id}"#, delete, true),
        spec("effects.bins.add", "Add to Custom Bin", r#"{"bin":id,"items":["<effect id>"|"preset:<name>"|"lumetri:<name>"],"at":n?}"#, add, true),
        spec("effects.bins.remove", "Remove from Custom Bin", r#"{"bin":id,"items":[str]}"#, remove, true),
    ]
}

/// Whether `item` names something the panel can show now.
pub fn known(s: &Session, item: &str) -> bool {
    if let Some(name) = item.strip_prefix(PRESET) {
        return s.presets.find(name).is_some_and(|p| p.name == name);
    }
    if let Some(name) = item.strip_prefix(GRADING) {
        return filmcraft_render::lumetri_presets::presets().iter().any(|p| p.name == name);
    }
    filmcraft_project::find_effect(item).is_some_and(|d| !d.category.is_empty())
}

fn items_p(s: &Session, p: &Value, cmd: &str) -> Result<Vec<String>> {
    let Some(list) = p.get("items").filter(|v| !v.is_null()) else { return Ok(Vec::new()) };
    let list = list.as_array().ok_or_else(|| bad(cmd, "`items` must be a list"))?;
    let mut out: Vec<String> = Vec::new();
    for v in list {
        let item = v.as_str().filter(|i| known(s, i)).ok_or_else(|| bad(cmd, format!("no effect or preset {v}")))?;
        if !out.iter().any(|o| o == item) {
            out.push(item.to_string());
        }
    }
    Ok(out)
}

fn name_p(p: &Value, cmd: &str) -> Result<Option<String>> {
    let Some(name) = str_p(p, "name") else { return Ok(None) };
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() || name.chars().count() > MAX_NAME || name.chars().any(char::is_control) {
        return Err(bad(cmd, format!("a bin needs a name of 1 to {MAX_NAME} characters")));
    }
    Ok(Some(name))
}

fn position(s: &Session, p: &Value, cmd: &str) -> Result<usize> {
    let id = u64_p(p, "bin").ok_or_else(|| bad(cmd, "need `bin`"))?;
    s.prefs.effect_bins.bins.iter().position(|b| b.id == id).ok_or_else(|| bad(cmd, format!("no custom bin {id}")))
}

/// Change the bins and save the settings. When they cannot be saved, nothing changes.
fn change<R>(s: &mut Session, f: impl FnOnce(&mut Vec<EffectBin>) -> R) -> Result<R> {
    let before = s.prefs.clone();
    let mut prefs = before.clone();
    let r = f(&mut prefs.effect_bins.bins);
    if prefs != before
        && let Err(e) = s.set_prefs(prefs)
    {
        s.prefs = before;
        return Err(EngineError::Other(format!("the settings could not be saved: {e}")));
    }
    Ok(r)
}

fn taken(bins: &[EffectBin], name: &str, but: Option<u64>) -> bool {
    bins.iter().any(|b| Some(b.id) != but && b.name.eq_ignore_ascii_case(name))
}

fn create(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "effects.bins.create";
    let (name, items) = (name_p(p, CMD)?, items_p(s, p, CMD)?);
    let bins = &s.prefs.effect_bins.bins;
    if bins.len() >= MAX {
        return Err(bad(CMD, format!("there can be at most {MAX} custom bins")));
    }
    let name = match name {
        Some(n) if taken(bins, &n, None) => return Err(bad(CMD, format!("there is already a custom bin named {n}"))),
        Some(n) => n,
        None => (1..).map(|n| if n == 1 { "Custom Bin".to_string() } else { format!("Custom Bin {n}") }).find(|n| !taken(bins, n, None)).unwrap_or_default(),
    };
    let id = bins.iter().map(|b| b.id).max().unwrap_or(0).saturating_add(1);
    let bin = EffectBin { id, name, items };
    let out = json!({"bin": id, "name": bin.name});
    change(s, |b| b.push(bin))?;
    Ok(out)
}

fn rename(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "effects.bins.rename";
    let at = position(s, p, CMD)?;
    let name = name_p(p, CMD)?.ok_or_else(|| bad(CMD, "need `name`"))?;
    let bins = &s.prefs.effect_bins.bins;
    if taken(bins, &name, Some(bins[at].id)) {
        return Err(bad(CMD, format!("there is already a custom bin named {name}")));
    }
    let out = json!({"bin": bins[at].id, "name": name});
    change(s, |b| b[at].name = name)?;
    Ok(out)
}

fn delete(s: &mut Session, p: &Value) -> Result<Value> {
    let at = position(s, p, "effects.bins.delete")?;
    let gone = change(s, |b| b.remove(at))?;
    Ok(json!({"bin": gone.id, "name": gone.name, "items": gone.items}))
}

fn add(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "effects.bins.add";
    let at = position(s, p, CMD)?;
    let items = items_p(s, p, CMD)?;
    if items.is_empty() {
        return Err(bad(CMD, "need `items`"));
    }
    let before = u64_p(p, "at").map(|n| n as usize);
    let full = s.prefs.effect_bins.bins[at].items.iter().filter(|i| !items.contains(i)).count() + items.len() > MAX;
    if full {
        return Err(bad(CMD, format!("a bin holds at most {MAX} effects")));
    }
    change(s, |b| {
        let list = &mut b[at].items;
        // an item is in a bin once: adding it again moves it
        let mut to = before.unwrap_or(list.len()).min(list.len());
        to -= list[..to].iter().filter(|i| items.contains(i)).count();
        list.retain(|i| !items.contains(i));
        list.splice(to..to, items);
    })?;
    Ok(json!({"bin": s.prefs.effect_bins.bins[at].id, "items": s.prefs.effect_bins.bins[at].items}))
}

fn remove(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "effects.bins.remove";
    let at = position(s, p, CMD)?;
    // an item whose preset is gone can still be taken out
    let items: Vec<String> = p.get("items").and_then(Value::as_array).into_iter().flatten().filter_map(|v| v.as_str().map(str::to_string)).collect();
    if !s.prefs.effect_bins.bins[at].items.iter().any(|i| items.contains(i)) {
        return Err(bad(CMD, "that is not in the bin"));
    }
    change(s, |b| b[at].items.retain(|i| !items.contains(i)))?;
    Ok(json!({"bin": s.prefs.effect_bins.bins[at].id, "items": s.prefs.effect_bins.bins[at].items}))
}

/// A saved preset got a new name: the bins that hold it follow.
pub(crate) fn preset_renamed(s: &mut Session, from: &str, to: &str) -> Result<()> {
    let (from, to) = (format!("{PRESET}{from}"), format!("{PRESET}{to}"));
    change(s, |bins| {
        for i in bins.iter_mut().flat_map(|b| &mut b.items).filter(|i| **i == from) {
            i.clone_from(&to);
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bins(s: &Session) -> Vec<(String, Vec<String>)> {
        s.prefs.effect_bins.bins.iter().map(|b| (b.name.clone(), b.items.clone())).collect()
    }

    #[test]
    fn bins_hold_effects_and_presets_and_are_saved_with_the_settings() {
        let dir = crate::media_test_util::tmp_dir("effect-bins");
        let mut s = Session { prefs_path: Some(dir.join("preferences.json")), ..Session::default() };
        let a = s.execute("effects.bins.create", json!({})).unwrap()["bin"].clone();
        let b = s.execute("effects.bins.create", json!({})).unwrap()["bin"].clone();
        s.execute("effects.bins.rename", json!({"bin": a, "name": " Every  day "})).unwrap();
        let grading = format!("{GRADING}{}", filmcraft_render::lumetri_presets::presets()[0].name);
        let preset = format!("{PRESET}{}", s.presets.all()[0].name);
        s.execute("effects.bins.add", json!({"bin": a, "items": ["gaussian_blur", "cross_dissolve", preset]})).unwrap();
        s.execute("effects.bins.add", json!({"bin": a, "items": [grading], "at": 1})).unwrap();
        // again: it moves, it is not there twice
        s.execute("effects.bins.add", json!({"bin": a, "items": ["gaussian_blur"], "at": 4})).unwrap();
        let want = vec![grading, "cross_dissolve".into(), preset.clone(), "gaussian_blur".into()];
        assert_eq!(bins(&s), [("Every day".to_string(), want.clone()), ("Custom Bin 2".into(), vec![])]);
        // what does not exist, a taken name and an unknown bin are refused and change nothing
        for (cmd, p) in [
            ("effects.bins.add", json!({"bin": b, "items": ["no_such_effect"]})),
            ("effects.bins.add", json!({"bin": b, "items": ["preset:no such preset"]})),
            ("effects.bins.rename", json!({"bin": b, "name": "every DAY"})),
            ("effects.bins.rename", json!({"bin": b, "name": "  "})),
            ("effects.bins.delete", json!({"bin": 99})),
            ("effects.bins.remove", json!({"bin": b, "items": ["gaussian_blur"]})),
        ] {
            assert!(s.execute(cmd, p.clone()).is_err(), "{cmd} {p}");
        }
        // another session reads them from the settings file; a project knows nothing of them
        let saved = crate::autosave::Preferences::load(&dir.join("preferences.json"));
        assert_eq!(saved.effect_bins, s.prefs.effect_bins);
        assert!(!serde_json::to_string(&*s.project).unwrap().contains("Every day"));
        s.execute("effects.bins.remove", json!({"bin": a, "items": [preset]})).unwrap();
        s.execute("effects.bins.delete", json!({"bin": b})).unwrap();
        assert_eq!(bins(&s), [("Every day".to_string(), want.into_iter().filter(|i| *i != preset).collect::<Vec<_>>())]);
    }

    #[test]
    fn a_renamed_preset_stays_in_its_bins() {
        let mut s = Session::default();
        s.execute("file.openDemoProject", json!({})).unwrap();
        let clip = s.active_sequence().unwrap().video_tracks[0].items[0].id.0;
        s.execute("effects.apply", json!({"clips": [clip], "effect": "gaussian_blur"})).unwrap();
        s.execute("presets.save", json!({"clip": clip, "name": "Soft"})).unwrap();
        let bin = s.execute("effects.bins.create", json!({"items": ["preset:Soft"]})).unwrap()["bin"].clone();
        s.execute("presets.rename", json!({"name": "Soft", "to": "Softer"})).unwrap();
        assert_eq!(bins(&s)[0].1, ["preset:Softer"]);
        // a deleted preset is no longer known, and can still be taken out
        s.execute("presets.delete", json!({"name": "Softer"})).unwrap();
        assert!(!known(&s, "preset:Softer"));
        s.execute("effects.bins.remove", json!({"bin": bin, "items": ["preset:Softer"]})).unwrap();
        assert!(bins(&s)[0].1.is_empty());
    }
}
