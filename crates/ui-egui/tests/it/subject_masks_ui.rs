//! Subject masks in the UI: Select Object, a click in the Program monitor, the outline, Analyze and
//! the places to check, with a made-up segmenter that finds one disc in the middle of every picture
//! and misses it for a while.

use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::support::{Drive, Launch, builder, demo_session, driver, reveal_in_effect_controls, save_settled_shot, with_shots};
use filmcraft_engine::smart_mask::segment::{Found, Matte, ObjectMap, Picture, Segmenter, Support};
use serde_json::json;

driver!(Driver);

/// How many pictures were looked at, and those in which the disc is missed, however often they are looked at.
#[derive(Default)]
struct Middle(Mutex<(usize, HashSet<u64>)>);

struct Disc(ObjectMap, (usize, usize));

fn inside(i: usize, w: usize, h: usize) -> bool {
    ((i % w) as f32 - w as f32 / 2.0).hypot((i / w) as f32 - h as f32 / 2.0) < h as f32 * 0.25
}

impl Segmenter for Middle {
    fn check(&self) -> Support {
        Support { objects: Ok(()), people: Err("this Mac cannot find people".into()) }
    }
    fn objects(&self, p: Picture) -> Result<Box<dyn Found>, String> {
        let mut hash = DefaultHasher::new();
        p.rgba.hash(&mut hash);
        let mut seen = self.0.lock().unwrap();
        seen.0 += 1;
        if (30..50).contains(&seen.0) {
            seen.1.insert(hash.finish());
        }
        let missed = seen.1.contains(&hash.finish());
        drop(seen);
        let (w, h) = (160, 90);
        let label = (0..w * h).map(|i| u8::from(inside(i, w, h) && !missed)).collect();
        Ok(Box::new(Disc(ObjectMap { w, h, label }, (p.w, p.h))))
    }
    fn people(&self, p: Picture) -> Result<Matte, String> {
        Ok(Matte::empty(p.w, p.h))
    }
}

impl Found for Disc {
    fn map(&self) -> &ObjectMap {
        &self.0
    }
    fn matte(&self, _: &[u8]) -> Result<Matte, String> {
        let (w, h) = self.1;
        Matte::new(w, h, (0..w * h).map(|i| u8::from(inside(i, w, h)) * 255).collect()).ok_or_else(|| "size".into())
    }
}

fn until(d: &mut Driver, what: &str, done: impl Fn(&mut Driver) -> bool) {
    let t0 = Instant::now();
    while !done(d) {
        assert!(t0.elapsed() < Duration::from_secs(90), "waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
        d.frames(1);
    }
}

#[test]
fn an_object_is_clicked_outlined_analysed_and_its_doubtful_places_are_listed() {
    let mut d = Driver::open(demo_session(), with_shots(builder().with_step_dt(1.0 / 60.0)));
    d.harness.state_mut().session.subjects.segmenter = Some(Arc::new(Middle::default()));
    d.ok("ui.set", json!({"workspace": "Effects"}));
    let seq = d.exec("sequence.inspect", json!({}));
    let clip = &seq["video"][0]["items"][0];
    let (id, start, dur) = (clip["clip"].as_u64().unwrap(), clip["start"].as_i64().unwrap(), clip["duration"].as_i64().unwrap());
    d.exec("playhead.set", json!({"time": start + dur / 2}));
    d.exec("timeline.select", json!({"clips": [id]}));
    d.frames(4);
    for fx in ["motion", "time_remap"] {
        d.ok("ui.click", json!({"id": format!("effectControls.effect.{fx}.twirl")}));
        d.frames(2);
    }
    let (object, people) = ("effectControls.opacity.subject.object", "effectControls.opacity.subject.people");
    reveal_in_effect_controls(&mut d, object, Driver::expect_rect);
    d.expect_rect(people);

    // armed, a click on the background says so and lets the user try again
    d.ok("ui.click", json!({"id": object}));
    d.frames(2);
    let p = d.expect_rect("program.picture");
    d.ok("ui.click", json!({"x": p[0] + p[2] * 0.06, "y": p[1] + p[3] * 0.1}));
    until(&mut d, "the first look", |d| !d.harness.state().session.subjects.looking());
    d.frames(3);
    let masks = |d: &mut Driver| d.exec("masks.list", json!({}))["masks"].as_array().unwrap().len();
    assert_eq!(masks(&mut d), 0, "nothing was made of the background");
    // on the object it makes the mask, outlined before anything is analysed
    d.ok("ui.click", json!({"x": p[0] + p[2] * 0.5, "y": p[1] + p[3] * 0.5}));
    until(&mut d, "the mask", |d| masks(d) == 1);
    d.frames(3);
    let outline = d.expect_rect("program.subject.outline");
    assert!((outline[0] + outline[2] / 2.0 - (p[0] + p[2] / 2.0)).abs() < 4.0, "{outline:?} in {p:?}");
    assert!((outline[3] / p[3] - 0.5).abs() < 0.06, "as high as the disc: {outline:?} in {p:?}");
    let analyze = "effectControls.opacity.mask0.subject.analyze";
    reveal_in_effect_controls(&mut d, analyze, Driver::expect_rect);
    save_settled_shot(&mut d, "subject-picked.png");

    // the check that ran when the tool was armed says that people cannot be found
    until(&mut d, "the support check", |d| d.harness.state().session.subjects.support().is_some());
    d.ok("ui.click", json!({"id": people}));
    d.frames(2);
    assert_eq!(masks(&mut d), 1, "the button is off");

    d.ok("ui.click", json!({"id": analyze}));
    d.frames(1);
    until(&mut d, "the analysis", |d| d.exec("masks.uncertain", json!({"clip": id}))["status"]["state"] == "ready");
    d.frames(3);
    let ranges = d.exec("masks.uncertain", json!({"clip": id}))["ranges"].as_array().unwrap().clone();
    assert!(!ranges.is_empty());
    let check = "effectControls.opacity.mask0.subject.check";
    reveal_in_effect_controls(&mut d, check, Driver::expect_rect);
    save_settled_shot(&mut d, "subject-analysed.png");
    d.ok("ui.click", json!({"id": check}));
    d.frames(3);
    save_settled_shot(&mut d, "subject-check-menu.png");
    d.ok("ui.click", json!({"id": format!("{check}.0")}));
    d.frames(2);
    assert_eq!(d.harness.state().session.playhead().0, ranges[0]["start"].as_i64().unwrap(), "the playhead goes there");
}
