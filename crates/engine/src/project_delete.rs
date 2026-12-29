//! Project panel ▸ **Delete with Options…**: where the items are used (`project.usage`), and
//! deleting them from the project only or from the sequences too (`project.deleteWithOptions`), in
//! one undo step.
//!
//! From the project only is `project.delete`: the clips of a deleted media file stay on the
//! timeline, offline. From the sequences too removes the clips first, sound included, and leaves
//! gaps, so nothing else moves. Files on disk are never touched.

use std::collections::BTreeSet;

use filmcraft_project::{BinId, ClipId, ItemId, ItemKind, Project};
use serde_json::{Value, json};

use crate::commands::{CommandSpec, bad, bool_p};
use crate::{EngineError, Result, Session};

const CMD: &str = "project.deleteWithOptions";

pub(crate) fn commands() -> Vec<CommandSpec> {
    let spec = |id, label, params, run, journal| CommandSpec {
        id,
        label,
        menu: &[],
        shortcut: None,
        params,
        enabled: has_items,
        run,
        journal,
        named: crate::commands::NamedKeys::NONE,
    };
    vec![
        spec("project.usage", "Where Items Are Used", r#"{"items":[id]?} (a bin's id stands for what is in it)"#, usage, false),
        spec(CMD, "Delete with Options…", r#"{"items":[id]?,"fromSequences":bool=false} (true also removes their clips from every sequence)"#, delete, true),
    ]
}

fn has_items(s: &Session) -> std::result::Result<(), String> {
    if s.state.project_selection.is_empty() { Err("select an item in the Project panel".into()) } else { Ok(()) }
}

/// The items `p` names, or the selected ones, with everything in the bins among them.
fn items(s: &Session, p: &Value) -> (Vec<u64>, BTreeSet<ItemId>) {
    let asked: Vec<u64> = match p.get("items").and_then(Value::as_array) {
        Some(a) => a.iter().filter_map(Value::as_u64).collect(),
        None => s.state.project_selection.iter().map(|i| i.0).collect(),
    };
    let mut all = BTreeSet::new();
    for id in &asked {
        match s.project.root.find_bin(BinId(*id)).filter(|b| b.id != s.project.root.id) {
            Some(bin) => {
                let mut inside = Vec::new();
                bin.all_items(&mut inside);
                all.extend(inside);
            }
            None => all.extend(Some(ItemId(*id)).filter(|i| s.project.item(*i).is_some())),
        }
    }
    (asked, all)
}

/// The clips one sequence has of some items.
struct Use {
    sequence: ItemId,
    name: String,
    clips: Vec<ClipId>,
    /// "V1", "A2" of the tracks they are on, and of those that are locked.
    tracks: Vec<String>,
    locked: Vec<String>,
    first: filmcraft_time::Tick,
}

/// Where `of` are used, in sequences that are not themselves among `gone`.
fn uses(p: &Project, of: &BTreeSet<ItemId>, gone: &BTreeSet<ItemId>) -> Vec<Use> {
    let mut out = Vec::new();
    for it in p.sequences().filter(|i| !gone.contains(&i.id)) {
        let Some(q) = it.as_sequence() else { continue };
        let mut u = Use { sequence: it.id, name: it.name.clone(), clips: vec![], tracks: vec![], locked: vec![], first: filmcraft_time::Tick::MAX };
        for t in q.all_tracks() {
            let before = u.clips.len();
            for c in t.items.iter().filter(|c| of.contains(&c.item)) {
                u.clips.push(c.id);
                u.first = u.first.min(c.start);
            }
            if u.clips.len() > before {
                let label = filmcraft_edit::track_label(q, t.id);
                if t.locked {
                    u.locked.push(label.clone());
                }
                u.tracks.push(label);
            }
        }
        if !u.clips.is_empty() {
            out.push(u);
        }
    }
    out
}

fn usage(s: &mut Session, p: &Value) -> Result<Value> {
    let (_, all) = items(s, p);
    let rows: Vec<Value> = all
        .iter()
        .filter_map(|id| {
            let it = s.project.item(*id)?;
            let found: Vec<Value> = uses(&s.project, &BTreeSet::from([*id]), &all)
                .into_iter()
                .map(|u| json!({"sequence": u.sequence.0, "name": u.name, "clips": u.clips.len(), "tracks": u.tracks, "locked": u.locked, "first": u.first.0}))
                .collect();
            // what else needs the item: subclips that stay, and rendered clips that can be restored to it
            let subclips =
                s.project.items.values().filter(|i| !all.contains(&i.id) && matches!(i.kind, ItemKind::Subclip { parent, .. } if parent == *id)).count();
            let rendered = s.project.rendered.iter().filter(|(file, r)| !all.contains(file) && r.original.item == *id).count();
            Some(json!({"item": id.0, "name": it.name, "uses": found, "subclips": subclips, "renderedFrom": rendered}))
        })
        .collect();
    let clips: usize = uses(&s.project, &all, &all).iter().map(|u| u.clips.len()).sum();
    Ok(json!({"items": rows, "clips": clips}))
}

fn delete(s: &mut Session, p: &Value) -> Result<Value> {
    let (asked, all) = items(s, p);
    if asked.is_empty() || (all.is_empty() && !asked.iter().any(|b| s.project.root.find_bin(BinId(*b)).is_some())) {
        return Err(bad(CMD, "none of these items is in the project"));
    }
    let everywhere = bool_p(p, "fromSequences").unwrap_or(false);
    let used = if everywhere { uses(&s.project, &all, &all) } else { Vec::new() };
    if let Some(u) = used.iter().find(|u| !u.locked.is_empty()) {
        return Err(EngineError::Other(format!("{} in {} is locked; unlock it to delete its clips", u.locked.join(", "), u.name)));
    }
    let removed: usize = used.iter().map(|u| u.clips.len()).sum();
    let mut out = s.edit_group("Delete", |s| {
        if !used.is_empty() {
            s.edit("Delete", |pr, _| {
                for u in &used {
                    let q = pr.sequence_mut(u.sequence).ok_or(EngineError::NoSequence)?;
                    filmcraft_edit::delete_items(q, &u.clips);
                }
                Ok(())
            })?;
        }
        s.execute("project.delete", json!({"items": asked}))
    })?;
    out["clips"] = json!(removed);
    out["sequences"] = json!(used.len());
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media_test_util::{make_movie, session_with, tmp_dir};
    use filmcraft_media::DemoScene;

    /// Two movies on V1/A1 of one sequence, the first also on V2 of a second one.
    fn project(name: &str) -> (Session, Vec<ItemId>, ItemId, ItemId) {
        let dir = tmp_dir(name);
        let files = [dir.join("One.mov"), dir.join("Two.mov")];
        for (f, scene) in files.iter().zip([DemoScene::Forest, DemoScene::Dunes]) {
            make_movie(f, scene, 64, 36, 6);
        }
        let (mut s, items, first) = session_with(&[&files[0], &files[1]]);
        s.execute("file.newSequence", json!({"name": "Second", "width": 64, "height": 36, "fps": 24})).unwrap();
        let second = s.state.active_sequence.unwrap();
        s.execute("timeline.place", json!({"item": items[0].0, "track": "V2", "time": 0})).unwrap();
        (s, items, first, second)
    }

    fn clips(s: &Session, seq: ItemId, item: ItemId) -> usize {
        s.project.sequence(seq).unwrap().all_tracks().flat_map(|t| &t.items).filter(|i| i.item == item).count()
    }

    #[test]
    fn usage_names_the_sequences_and_tracks() {
        let (mut s, items, first, second) = project("delete-usage");
        let r = s.execute("project.usage", json!({"items": [items[0].0]})).unwrap();
        let uses = r["items"][0]["uses"].as_array().unwrap();
        let of = |seq: ItemId| uses.iter().find(|u| u["sequence"] == seq.0).unwrap();
        assert_eq!((&of(first)["clips"], &of(first)["tracks"]), (&json!(2), &json!(["V1", "A1"])));
        assert!(of(second)["tracks"].as_array().unwrap().contains(&json!("V2")), "{r}");
        // a bin stands for what is in it, and a sequence that goes too is no use to warn about
        s.execute("project.select", json!({"items": [items[1].0]})).unwrap();
        let bin = s.execute("file.newBinFromSelection", json!({})).unwrap()["bin"].as_u64().unwrap();
        let r = s.execute("project.usage", json!({"items": [bin, first.0]})).unwrap();
        assert_eq!(r["clips"], 0, "{r}");
    }

    #[test]
    fn deleting_from_the_sequences_too_is_one_step() {
        let (mut s, items, first, second) = project("delete-all");
        let before = s.project.clone();
        let steps = s.history.undo.len();
        let r = s.execute(CMD, json!({"items": [items[0].0], "fromSequences": true})).unwrap();
        assert_eq!((r["sequences"].as_u64(), r["offline"].as_u64()), (Some(2), Some(0)), "{r}");
        assert!(s.project.item(items[0]).is_none());
        assert_eq!((clips(&s, first, items[0]), clips(&s, second, items[0])), (0, 0));
        // the other clip stays where it was
        let at = |p: &Project| p.sequence(first).unwrap().video_tracks[0].items.iter().find(|i| i.item == items[1]).unwrap().start;
        assert_eq!(at(&s.project), at(&before));
        assert_eq!(s.history.undo.len(), steps + 1);
        s.undo();
        assert_eq!(*s.project, *before);
        // from the project only: the clips stay, offline
        s.execute(CMD, json!({"items": [items[0].0]})).unwrap();
        assert!(clips(&s, first, items[0]) == 2 && s.project.item(items[0]).unwrap().as_media().unwrap().offline);
        s.undo();
        assert_eq!(*s.project, *before);
    }

    #[test]
    fn a_locked_track_stops_it_and_nothing_changes() {
        let (mut s, items, first, _) = project("delete-locked");
        s.state.active_sequence = Some(first);
        s.execute("timeline.setTrack", json!({"track": "A1", "locked": true})).unwrap();
        let before = s.project.clone();
        let e = s.execute(CMD, json!({"items": [items[0].0], "fromSequences": true})).unwrap_err().to_string();
        assert!(e.contains("A1") && e.contains("locked"), "{e}");
        assert!(std::sync::Arc::ptr_eq(&before, &s.project));
        assert!(s.execute(CMD, json!({"items": [999_999]})).is_err());
        s.state.project_selection.clear();
        assert!(!s.is_enabled(CMD));
    }
}
