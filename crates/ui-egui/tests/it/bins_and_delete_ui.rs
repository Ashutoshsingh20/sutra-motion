//! The Effects panel's custom bins, Delete with Options in the Project panel, and the side the trim
//! monitor edits, each by the pointer and by its key of the Premiere-compatible set.

use serde_json::{Value, json};

use crate::support::{Drive, Launch, builder, demo_session, driver, with_snapshots};

driver!(Driver);

impl Driver {
    fn demo() -> Self {
        let mut d = Self::open(demo_session(), with_snapshots(builder().with_step_dt(1.0 / 60.0)));
        d.exec("shortcuts.loadPreset", json!({"name": "Premiere Pro Compatible"}));
        d.frames(3);
        d
    }

    fn bins(&mut self) -> Vec<(String, Vec<String>)> {
        self.app().session.prefs.effect_bins.bins.iter().map(|b| (b.name.clone(), b.items.clone())).collect()
    }

    fn key(&mut self, key: &str) {
        self.ok("ui.key", json!({"key": key}));
        self.frames(3);
    }

    fn dialog(&mut self, key: &str) -> Option<Value> {
        self.ok("ui.inspect", json!({}))["dialogs"].as_array().unwrap().iter().find(|d| d["key"] == key).cloned()
    }

    /// Whether a text of the window has `text` in it.
    fn shows(&self, text: &str) -> bool {
        use egui_kittest::kittest::{By, Queryable as _};
        let has = |words: Option<String>| words.is_some_and(|words| words.contains(text));
        self.harness.query_all(By::new().predicate(|a| has(a.value()) || has(a.label()))).next().is_some()
    }

    fn drag(&mut self, from: &str, to: &str) {
        let mid = |r: [f64; 4]| json!({"x": r[0] + 40.0, "y": r[1] + r[3] / 2.0});
        let (a, b) = (self.element_rect(from).unwrap(), self.element_rect(to).unwrap());
        self.ok("ui.drag", json!({"from": mid(a), "to": mid(b)}));
        self.frames(3);
    }
}

#[test]
fn effects_go_into_a_custom_bin_and_out_again() {
    let mut d = Driver::demo();
    d.ok("ui.set", json!({"workspace": "Effects"}));
    d.frames(3);
    // the button makes a bin whose name is ready to type over
    d.click("effects.newBin");
    d.frames(3);
    assert_eq!(d.bins(), [("Custom Bin".to_string(), vec![])]);
    d.ok("ui.type", json!({"text": "Every day"}));
    d.frames(1);
    d.key("Enter");
    assert_eq!(d.bins()[0].0, "Every day");
    let bin = format!("effects.bin.{}", d.app().session.prefs.effect_bins.bins[0].id);
    // dragged from the folders, an effect is in the bin and still in its folder
    d.app().ui.effects_search = "gaussian".into();
    d.frames(3);
    assert!(d.element_rect(&bin).is_none(), "a search shows only bins with a match");
    d.app().ui.effects_search.clear();
    d.click("effects.folder.Video Effects");
    d.click("effects.folder.Video Effects/Color Correction");
    d.frames(2);
    d.drag("effects.item.brightness_contrast", &bin);
    assert_eq!(d.bins()[0].1, ["brightness_contrast"]);
    assert!(d.element_rect("effects.item.brightness_contrast").is_some());
    let inside = format!("{bin}.brightness_contrast");
    assert!(d.element_rect(&inside).is_some(), "the bin opens");
    d.snapshot("effects-bin", Some("panel.Effects"));
    // the row in the bin does what the effect does
    let clip = d.app().session.active_sequence().unwrap().video_tracks[0].items[0].id;
    d.exec("timeline.select", json!({"clips": [clip.0]}));
    let r = d.element_rect(&inside).unwrap();
    d.ok("ui.click", json!({"x": r[0] + 60.0, "y": r[1] + r[3] / 2.0, "count": 2}));
    d.frames(3);
    let applied =
        |d: &mut Driver| d.app().session.active_sequence().unwrap().find_item(clip).unwrap().1.effects.iter().any(|e| e.effect == "brightness_contrast");
    assert!(applied(&mut d));
    // Delete takes it out of the bin, not off the clip; then the bin itself; then it has nothing to do
    d.click(&inside);
    d.key("Backspace");
    assert_eq!(d.bins(), [("Every day".to_string(), vec![])]);
    assert!(applied(&mut d) && d.app().session.active_sequence().unwrap().find_item(clip).is_some());
    d.click(&bin);
    d.key("Backspace");
    assert!(d.bins().is_empty());
    assert!(d.app().session.active_sequence().unwrap().find_item(clip).is_some());
    // the key of the Premiere-compatible set, with the panel in focus
    d.key("Cmd+/");
    assert_eq!(d.bins().len(), 1);
}

#[test]
fn delete_with_options_says_where_an_item_is_used() {
    let mut d = Driver::demo();
    let item = d.app().session.active_sequence().unwrap().video_tracks[0].items[0].item;
    let before = d.app().session.project.clone();
    let uses = |d: &mut Driver| {
        d.app()
            .session
            .project
            .sequences()
            .filter_map(|i| i.as_sequence())
            .flat_map(|q| q.all_tracks())
            .flat_map(|t| &t.items)
            .filter(|i| i.item == item)
            .count()
    };
    let n = uses(&mut d);
    assert!(n >= 2, "picture and sound");
    d.exec("project.select", json!({"items": [item.0]}));
    d.ok("ui.set", json!({"focused": "Project"}));
    d.frames(2);
    d.key("Cmd+Delete");
    assert!(d.dialog("deleteOptions").is_some(), "the dialog is open");
    for text in [format!("{n} clip(s)"), "V1".into(), "Main Edit".into()] {
        assert!(d.shows(&text), "the dialog says {text}");
    }
    d.snapshot("delete-options", None);
    // Cancel changes nothing
    d.click("deleteOptions.cancel");
    assert!(std::sync::Arc::ptr_eq(&before, &d.app().session.project));
    d.key("Cmd+Delete");
    d.click("deleteOptions.from.sequences");
    d.click("deleteOptions.ok");
    assert_eq!(uses(&mut d), 0);
    assert!(d.app().session.project.item(item).is_none());
    d.exec("edit.undo", json!({}));
    assert_eq!(*before, *d.app().session.project, "one undo step");
}

#[test]
fn a_key_picks_the_side_the_trim_monitor_edits() {
    let mut d = Driver::demo();
    // a cut between two clips that touch
    let (left, right) = {
        let q = d.app().session.active_sequence().unwrap();
        let t = &q.video_tracks[0].items;
        let i = (1..t.len()).find(|i| t[i - 1].end() == t[*i].start).unwrap();
        (t[i - 1].id, t[i].id)
    };
    d.exec("trim.selectEditPoint", json!({"clip": left.0, "edge": "out", "kind": "roll"}));
    d.frames(3);
    let point = |d: &mut Driver| {
        let e = d.app().session.state.edit_points[0];
        (e.clip, e.out, serde_json::to_value(e.kind).unwrap())
    };
    let roll = point(&mut d);
    assert_eq!(roll.2, "roll");
    d.key("Alt+1");
    assert_eq!(point(&mut d), (left, true, json!("ripple")));
    d.key("Alt+1");
    assert_eq!(point(&mut d), (right, false, json!("ripple")));
    d.key("Alt+1");
    assert_eq!(point(&mut d).2, "roll");
    d.exec("trim.side", json!({"side": "incoming"}));
    assert_eq!((point(&mut d).0, point(&mut d).1), (right, false));
}
