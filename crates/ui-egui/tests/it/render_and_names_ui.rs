//! Render and Replace through its dialog and job, and track names edited in the headers.

use serde_json::{Value, json};

use super::media_ui::tmp_dir;
use crate::support::{Drive, Launch, builder, demo_session, driver, with_snapshots};

driver!(Driver);

impl Driver {
    fn demo() -> Self {
        let mut d = Self::open(demo_session(), with_snapshots(builder().with_step_dt(1.0 / 60.0)));
        d.frames(3);
        d
    }

    fn v1(&mut self) -> Vec<filmcraft_engine::project::TrackItem> {
        self.app().session.active_sequence().unwrap().video_tracks[0].items.clone()
    }

    fn name(&mut self, video: bool, i: usize) -> String {
        let q = self.app().session.active_sequence().unwrap();
        if video { q.video_tracks[i].name.clone() } else { q.audio_tracks[i].name.clone() }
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

    fn double_click(&mut self, x: f64, y: f64) {
        // long enough after the last click not to be one more of the same series
        self.frames(40);
        self.ok("ui.click", json!({"x": x, "y": y, "count": 2}));
        self.frames(3);
    }
}

#[test]
fn render_and_replace_from_the_clip_menu_and_back() {
    let mut d = Driver::demo();
    let clip = d.v1()[0].clone();
    d.exec("timeline.select", json!({"clips": [clip.id.0]}));
    d.exec("effects.apply", json!({"clips": [clip.id.0], "effect": "gaussian_blur"}));
    // short, so the test renders a few frames
    let frames = d.app().session.sequence_rate().frame_at(clip.duration);
    d.exec("timeline.trim", json!({"clip": clip.id.0, "edge": "out", "mode": "regular", "deltaFrames": 6 - frames}));
    let original = d.v1()[0].clone();
    let dir = tmp_dir("ui-render");
    // the right-click menu has both rows; only the first can run
    let rows = d.app().session.is_enabled("clip.renderAndReplace") && !d.app().session.is_enabled("clip.restoreUnrendered");
    assert!(rows);
    d.menu("clip.renderAndReplace");
    let dialog = d.dialog("renderReplace").expect("the dialog is open");
    d.snapshot("render-replace", None);
    d.ok("ui.dialog.set", json!({"dialog": dialog["id"], "field": "folder", "value": dir.to_string_lossy()}));
    d.ok("ui.dialog.set", json!({"dialog": dialog["id"], "field": "handles", "value": 2}));
    d.click("renderReplace.preset.prores_4444");
    d.click("renderReplace.ok");
    assert!(d.dialog("renderReplace").is_none(), "accepted");
    assert_eq!(d.v1()[0], original, "nothing changes before the file is done");
    d.wait_until("the rendered clip", |d| d.v1()[0].item != original.item);
    let now = d.v1()[0].clone();
    assert_eq!((now.id, now.start, now.duration), (original.id, original.start, original.duration));
    assert!(std::fs::read_dir(&dir).unwrap().count() == 1);
    d.menu("clip.restoreUnrendered");
    assert_eq!(d.v1()[0], original);
    // a clip that cannot be rendered is explained in the dialog, which stays open
    let adjust = d.exec("file.newAdjustmentLayer", json!({}))["item"].clone();
    d.exec("timeline.place", json!({"item": adjust, "track": "V3", "time": 0}));
    let layer = d.app().session.active_sequence().unwrap().video_tracks[2].items[0].id.0;
    d.exec("timeline.select", json!({"clips": [layer]}));
    d.menu("clip.renderAndReplace");
    d.click("renderReplace.ok");
    assert!(d.dialog("renderReplace").is_some() && d.shows("adjustment layer"), "still open, and it says why");
}

#[test]
fn a_double_click_on_a_track_name_edits_it() {
    let mut d = Driver::demo();
    let height = d.app().ui.timeline.video_track_h;
    let row = d.element_rect("timeline.track.V1").unwrap();
    let switches = d.element_rect("timeline.track.V1.enabled").unwrap();
    // the name is in the lower half of the header, under the switches
    let (x, y) = (switches[0] + 4.0, row[1] + row[3] * 0.7);
    d.double_click(x, y);
    let field = d.element_rect("timeline.trackName").expect("the field is open");
    assert!(field[1] <= y && field[1] + field[3] >= y, "over the name: {field:?} {y}");
    assert_eq!(d.app().ui.timeline.video_track_h, height, "the height stays");
    d.snapshot("track-rename", None);
    // typing replaces the name, Enter keeps it
    d.ok("ui.type", json!({"text": "Interviews"}));
    d.frames(1);
    d.ok("ui.key", json!({"key": "Enter"}));
    d.frames(3);
    assert_eq!(d.name(true, 0), "Interviews");
    assert!(d.element_rect("timeline.trackName").is_none());
    // Escape gives up
    d.double_click(x, y);
    assert!(d.element_rect("timeline.trackName").is_some(), "open again");
    d.ok("ui.type", json!({"text": "Nothing"}));
    d.frames(1);
    d.ok("ui.key", json!({"key": "Escape"}));
    d.frames(3);
    assert_eq!(d.name(true, 0), "Interviews");
    assert!(d.element_rect("timeline.trackName").is_none());
    // a click elsewhere keeps it, like Enter
    d.double_click(x, y);
    assert!(d.element_rect("timeline.trackName").is_some(), "open again");
    d.ok("ui.type", json!({"text": "Main camera"}));
    d.frames(1);
    // by position: a click by id reaches the control without the pointer
    let lock = d.element_rect("timeline.track.V2.locked").unwrap();
    d.ok("ui.click", json!({"x": lock[0] + lock[2] / 2.0, "y": lock[1] + lock[3] / 2.0}));
    d.frames(3);
    assert_eq!(d.name(true, 0), "Main camera");
    d.exec("edit.undo", json!({}));
    d.exec("edit.undo", json!({}));
    assert_eq!(d.name(true, 0), "Interviews", "one step for the lock, one for the name");
    // above the name a double click still changes the height
    d.double_click(switches[0] + switches[2] + 24.0, row[1] + row[3] * 0.25);
    assert!(d.element_rect("timeline.trackName").is_none());
    assert_ne!(d.app().ui.timeline.video_track_h, height);

    // the header's menu does the same, and the mixer shows the name
    d.ok("ui.menu.invoke", json!({"id": "sequence.renameTrack", "params": {"track": "A1"}}));
    d.frames(3);
    d.ok("ui.type", json!({"text": "Narrator"}));
    d.frames(1);
    d.ok("ui.key", json!({"key": "Enter"}));
    d.frames(3);
    assert_eq!(d.name(false, 0), "Narrator");
    d.exec("timeline.setTrack", json!({"track": "A1", "muted": true}));
    assert!(d.app().session.active_sequence().unwrap().audio_tracks[0].muted, "A1 is still a place");
}
