//! Zoom commands on real clips: what is written is ordinary Motion keyframes, and no frame of a
//! zoom ever shows less of the clip's own place in the frame than before.

use std::path::Path;

use filmcraft_geom::{Rect, Vec2};
use filmcraft_media::generators::DemoScene;
use filmcraft_project::{ClipId, ParamValue, TrackItem};
use filmcraft_time::{FrameRate, Tick};
use serde_json::{Value, json};

use crate::Session;
use crate::capture::click_track::{Button, Click, ClickTrack, sidecar_path};
use crate::media_test_util::{make_movie_at, session_with, tmp_dir};

const W: f64 = 192.0;
const H: f64 = 108.0;

/// A 12 second clip of a movie with clicks at (seconds, x, y).
fn session(name: &str, clicks: &[(f64, f64, f64)]) -> (Session, u64) {
    let dir = tmp_dir(name);
    let movie = dir.join("rec.mov");
    make_movie_at(&movie, DemoScene::Dunes, W as u32, H as u32, FrameRate::new(10, 1), 120, 0);
    write_track(&movie, clicks);
    let (s, _, _) = session_with(&[&movie]);
    let clip = s.active_sequence().unwrap().video_tracks[0].items[0].id.0;
    (s, clip)
}

fn write_track(movie: &Path, clicks: &[(f64, f64, f64)]) {
    let us = |t: f64| (t * 1e6) as i64;
    let mut t = ClickTrack::new(W as u32, H as u32);
    t.duration_us = us(12.0);
    t.samples = vec![(0, 20.0, 20.0), (us(6.0), 20.0, 20.0), (us(6.1), 150.0, 90.0)];
    t.clicks = clicks.iter().map(|&(at, x, y)| Click { t: us(at), x, y, button: Button::Left, up: None }).collect();
    std::fs::write(sidecar_path(movie.to_str().unwrap()), t.to_json()).unwrap();
}

fn item(s: &Session, clip: u64) -> TrackItem {
    s.active_sequence().unwrap().find_item(ClipId(clip)).unwrap().1.clone()
}

/// Where the clip's picture lies in the frame at media time `t` (seconds), as the renderer places it.
fn placed(s: &Session, clip: u64, t: f64) -> Rect {
    let it = item(s, clip);
    let src = s.project.source_size(it.item).unwrap();
    let m = filmcraft_render::motion_matrix(s.active_sequence().unwrap(), &it, src, s.project.source_par(it.item), Tick::from_seconds_f64(t));
    m.bounds(&Rect::new(0.0, 0.0, f64::from(src.0), f64::from(src.1)))
}

/// The sequence pixel of a source pixel at `t`.
fn at(s: &Session, clip: u64, t: f64, x: f64, y: f64) -> Vec2 {
    let it = item(s, clip);
    let src = s.project.source_size(it.item).unwrap();
    filmcraft_render::motion_matrix(s.active_sequence().unwrap(), &it, src, s.project.source_par(it.item), Tick::from_seconds_f64(t)).apply(Vec2::new(x, y))
}

/// Every frame's picture covers `base`, the place the clip had before.
fn never_uncovers(s: &Session, clip: u64, base: Rect) {
    for i in 0..=480 {
        let r = placed(s, clip, f64::from(i) / 40.0);
        let ok = r.x <= base.x + 1e-6 && r.y <= base.y + 1e-6 && r.right() >= base.right() - 1e-6 && r.bottom() >= base.bottom() - 1e-6;
        assert!(ok, "{} s: {r:?} does not cover {base:?}", f64::from(i) / 40.0);
    }
}

fn keys(s: &Session, clip: u64, param: &str) -> usize {
    item(s, clip).effect("motion").unwrap().param(param).unwrap().keyframes.len()
}

fn set(s: &mut Session, clip: u64, param: &str, value: Value) {
    s.execute("effects.setParam", json!({"clip": clip, "effect": "motion", "param": param, "value": value})).unwrap();
}

#[test]
fn proposals_are_answered_one_by_one_and_undone_like_any_edit() {
    let (mut s, clip) = session("zoom_proposals", &[(2.0, 60.0, 40.0), (7.0, 180.0, 100.0)]);
    let (project, undo) = (s.project.clone(), s.history.undo.len());
    let v = s.execute("zoom.suggest", json!({"clip": clip})).unwrap();
    let list = v["proposals"].as_array().unwrap().clone();
    assert_eq!(list.len(), 2, "{v}");
    assert_eq!(list[0]["label"], json!("1 click"));
    assert!((list[0]["startSeconds"].as_f64().unwrap() - 1.25).abs() < 1e-6);
    assert!(std::sync::Arc::ptr_eq(&project, &s.project), "a suggestion changes nothing");
    s.execute("zoom.reject", json!({"proposal": list[0]["proposal"]})).unwrap();
    s.execute("zoom.accept", json!({"proposal": list[1]["proposal"]})).unwrap();
    assert!(s.execute("zoom.accept", json!({"all": true})).is_err(), "none is left");
    assert_eq!((keys(&s, clip, "scale"), keys(&s, clip, "position"), s.history.undo.len()), (4, 4, undo + 1));
    // only the accepted one is there: whole picture at 2 s, zoomed on the corner at 7 s
    let full = Rect::new(0.0, 0.0, W, H);
    assert_eq!(placed(&s, clip, 2.0), full);
    assert!((placed(&s, clip, 7.0).w - W * 1.8).abs() < 1e-6);
    let click = at(&s, clip, 7.0, 180.0, 100.0);
    assert!((0.0..=W).contains(&click.x) && (0.0..=H).contains(&click.y), "the click is in view: {click:?}");
    never_uncovers(&s, clip, full);
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(keys(&s, clip, "scale"), 0);
}

#[test]
fn a_zoom_works_from_wherever_the_clip_is_placed() {
    let clicks = [(2.0, 10.0, 100.0), (3.4, 185.0, 8.0), (8.0, 96.0, 54.0)];
    // smaller and off centre, stretched, turned, and with a moved anchor
    let places: [(&str, &[(&str, Value)]); 4] = [
        ("small", &[("scale", json!(50.0)), ("position", json!([60.0, 40.0]))]),
        ("stretched", &[("uniform_scale", json!(false)), ("scale", json!(120.0)), ("scale_width", json!(150.0))]),
        ("turned", &[("rotation", json!(180.0))]),
        ("anchored", &[("anchor", json!([0.0, 0.0])), ("position", json!([0.0, 0.0]))]),
    ];
    for (name, params) in places {
        let (mut s, clip) = session(&format!("zoom_place_{name}"), &clicks);
        for (p, v) in params {
            set(&mut s, clip, p, v.clone());
        }
        let base = placed(&s, clip, 0.0);
        let r = s.execute("zoom.auto", json!({"clip": clip, "depth": 2.5})).unwrap();
        assert!(r["applied"].as_u64().unwrap() >= 2, "{name}: {r}");
        never_uncovers(&s, clip, base);
        assert_eq!(placed(&s, clip, 0.0), base, "{name}: unchanged before");
        let end = placed(&s, clip, 11.99);
        assert!((end.x - base.x).abs() < 1e-9 && (end.w - base.w).abs() < 1e-9, "{name}: and after");
        // each click is inside the part of the frame the picture had
        for (t, x, y) in clicks {
            let p = at(&s, clip, t, x, y);
            assert!(
                p.x >= base.x - 1e-6 && p.x <= base.right() + 1e-6 && p.y >= base.y - 1e-6 && p.y <= base.bottom() + 1e-6,
                "{name}: {t} s at {p:?}, {base:?}"
            );
        }
    }
}

#[test]
fn every_easing_moves_scale_and_position_together() {
    for easing in ["linear", "smooth", "snappy"] {
        let (mut s, clip) = session(&format!("zoom_ease_{easing}"), &[(3.0, 5.0, 5.0)]);
        s.execute("zoom.auto", json!({"clip": clip, "easing": easing, "depth": 4.0})).unwrap();
        never_uncovers(&s, clip, Rect::new(0.0, 0.0, W, H));
        let half = placed(&s, clip, 2.55).w; // the middle of the move in, 2.25 to 2.85
        match easing {
            "linear" | "smooth" => assert!((half - W * 2.5).abs() < W * 0.02, "{easing}: {half}"),
            _ => assert!(half > W * 2.8, "quick to start: {half}"),
        }
    }
}

#[test]
fn a_trimmed_and_faster_clip_gets_the_zooms_it_shows() {
    let (mut s, clip) = session("zoom_trim", &[(1.0, 60.0, 40.0), (8.0, 60.0, 40.0)]);
    s.execute("edit.selectClips", json!({"clips": [clip]})).ok();
    s.edit_sequence("trim", |q, _, _| {
        let it = q.find_item_mut(ClipId(clip)).unwrap().1;
        it.source_in = Tick::from_seconds_f64(5.0);
        it.duration = Tick::from_seconds_f64(3.0);
        it.speed = 2.0;
        Ok(())
    })
    .unwrap();
    let v = s.execute("zoom.suggest", json!({"clip": clip})).unwrap();
    let p = v["proposals"].as_array().unwrap();
    assert_eq!(p.len(), 1, "the click at 1 s is cut away: {v}");
    // the click at media 8 s plays at (8 − 5) / 2 = 1.5 s; the view is there 0.15 s of media earlier
    let shown = Tick(p[0]["time"].as_i64().unwrap()).seconds();
    assert!((shown - 1.425).abs() < 0.01, "{shown}");
    // its 0.6 s move takes 0.6 s on the timeline: 1.2 s of media
    assert!((p[0]["startSeconds"].as_f64().unwrap() - (8.0 - 0.15 - 1.2)).abs() < 1e-3);
}

#[test]
fn motion_animated_by_hand_is_left_alone() {
    let (mut s, clip) = session("zoom_animated", &[(2.0, 60.0, 40.0), (8.0, 60.0, 40.0)]);
    s.edit_sequence("animate", |q, _, _| {
        let m = q.find_item_mut(ClipId(clip)).unwrap().1.effect_mut("motion").unwrap();
        let p = m.params.get_mut("scale").unwrap();
        p.put_keyframe(Tick::from_seconds_f64(1.8), ParamValue::Float(100.0));
        p.put_keyframe(Tick::from_seconds_f64(2.4), ParamValue::Float(130.0));
        Ok(())
    })
    .unwrap();
    let v = s.execute("zoom.suggest", json!({"clip": clip})).unwrap();
    assert_eq!((v["proposals"].as_array().unwrap().len(), v["alreadyAnimated"].as_u64()), (1, Some(1)), "{v}");
    let before = s.project.clone();
    let e = s.execute("zoom.add", json!({"clip": clip, "seconds": 2.0})).unwrap_err().to_string();
    assert!(e.contains("already animated") && std::sync::Arc::ptr_eq(&before, &s.project), "{e}");
    // the free one goes on from the value the animation left
    s.execute("zoom.accept", json!({"all": true})).unwrap();
    assert!((placed(&s, clip, 8.0).w - W * 1.3 * 1.8).abs() < 1e-6);
    // and asking again proposes nothing over it
    let v = s.execute("zoom.suggest", json!({"clip": clip})).unwrap();
    assert_eq!((v["proposals"].as_array().unwrap().len(), v["alreadyAnimated"].as_u64()), (0, Some(2)));
}

#[test]
fn a_zoom_by_hand_needs_no_pointer_track() {
    let dir = tmp_dir("zoom_manual");
    let movie = dir.join("import.mov");
    make_movie_at(&movie, DemoScene::Dunes, W as u32, H as u32, FrameRate::new(10, 1), 120, 0);
    let (mut s, _, _) = session_with(&[&movie]);
    let clip = s.active_sequence().unwrap().video_tracks[0].items[0].id.0;
    let e = s.execute("zoom.suggest", json!({"clip": clip})).unwrap_err().to_string();
    assert!(e.contains("no pointer track") && e.contains("by hand"), "{e}");
    s.set_playhead(Tick::from_seconds_f64(4.0));
    // no clip named and none selected: the one under the playhead
    s.execute("zoom.add", json!({"depth": 2.0, "x": 0.0, "y": 0.0})).unwrap();
    assert_eq!(placed(&s, clip, 4.0), Rect::new(0.0, 0.0, W * 2.0, H * 2.0), "the top left corner fills the frame");
    never_uncovers(&s, clip, Rect::new(0.0, 0.0, W, H));
    assert!(s.execute("zoom.add", json!({"x": 5.0})).is_err());
    assert!(s.execute("zoom.add", json!({"clip": clip, "seconds": 90.0})).is_err());
    assert!(s.execute("zoom.add", json!({"clip": 999_999})).is_err());
    // with a pointer track it goes where the pointer was
    write_track(&movie, &[]);
    s.execute("zoom.add", json!({"clip": clip, "seconds": 9.0, "depth": 2.0})).unwrap();
    assert_eq!(placed(&s, clip, 9.0).right(), W, "the pointer was near the lower right");
}

#[test]
fn a_locked_track_and_a_damaged_pointer_track_are_refused() {
    let (mut s, clip) = session("zoom_refused", &[(2.0, 60.0, 40.0)]);
    s.execute("timeline.setTrack", json!({"track": "V1", "locked": true})).unwrap();
    assert!(s.execute("zoom.auto", json!({"clip": clip})).unwrap_err().to_string().contains("locked"));
    s.execute("timeline.setTrack", json!({"track": "V1", "locked": false})).unwrap();
    let movie = tmp_dir_of(&s, clip);
    for damage in [&b"{\"format\""[..], b"[]", b"\xff\xfe", b""] {
        std::fs::write(sidecar_path(&movie), damage).unwrap();
        assert!(s.execute("zoom.suggest", json!({"clip": clip})).is_err());
    }
    // another project: its proposals do not carry over
    write_track(Path::new(&movie), &[(2.0, 60.0, 40.0)]);
    s.execute("zoom.suggest", json!({"clip": clip})).unwrap();
    s.execute("file.newProject", json!({"force": true})).unwrap();
    assert_eq!(s.execute("zoom.proposals", json!({})).unwrap()["proposals"], json!([]));
    assert!(s.execute("zoom.accept", json!({"all": true})).is_err());
}

fn tmp_dir_of(s: &Session, clip: u64) -> String {
    let (_, m, _) = s.project.resolve_media(item(s, clip).item).unwrap();
    match &m.media {
        filmcraft_project::MediaRef::File { path } => path.clone(),
        _ => panic!("not a file"),
    }
}

#[test]
fn settings_are_kept_and_cannot_leave_their_range() {
    let mut s = Session::default();
    let v = s.execute("zoom.settings", json!({"depth": 99.0, "sensitivity": -4.0, "easing": "snappy", "dwell": true})).unwrap();
    assert_eq!((v["settings"]["depth"].as_f64(), v["settings"]["sensitivity"].as_f64()), (Some(6.0), Some(0.0)));
    assert!(s.prefs.capture.zoom.dwell);
    assert!(s.execute("zoom.settings", json!({"easing": "wobbly"})).is_err());
}
