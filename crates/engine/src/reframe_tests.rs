//! Auto Reframe with a viewer that always knows where the subject is.

use std::sync::Arc;

use filmcraft_media::generators::DemoScene;
use filmcraft_time::Tick;
use serde_json::json;

use crate::Session;
use crate::media_search::{Seen, Sight, Viewer};
use crate::media_test_util::{make_movie, tmp_dir};
use crate::reframe::{Motion, best_centre, path, size_for};
use crate::smart_mask::segment::Picture;

fn thing(x: f64, w: f64, weight: f64) -> Seen {
    Seen { x, y: 0.5, w, h: 0.5, weight }
}

/// The subject is always at one place.
struct Fixed(f64);

impl Viewer for Fixed {
    fn look(&self, _: Picture) -> std::result::Result<Sight, String> {
        Ok(Sight::default())
    }
    fn subjects(&self, _: Picture) -> std::result::Result<Vec<Seen>, String> {
        Ok(vec![thing(self.0, 0.1, 1.0)])
    }
}

#[test]
fn the_new_size_keeps_the_shorter_side() {
    assert_eq!(size_for((9, 16), (1920, 1080)), (1080, 1920));
    assert_eq!(size_for((1, 1), (1920, 1080)), (1080, 1080));
    assert_eq!(size_for((4, 5), (3840, 2160)), (2160, 2700));
    assert_eq!(size_for((16, 9), (1080, 1920)), (1920, 1080));
}

#[test]
fn the_window_shows_the_most_and_stays_inside_the_picture() {
    let vertical = 0.316;
    let (x, _) = best_centre(&[thing(0.95, 0.08, 1.0)], vertical, 1.0).unwrap();
    assert!((x - (1.0 - vertical / 2.0)).abs() < 1e-9, "not past the edge: {x}");
    let two = [thing(0.4, 0.1, 1.0), thing(0.55, 0.1, 1.0), thing(0.95, 0.05, 0.3)];
    let (x, _) = best_centre(&two, vertical, 1.0).unwrap();
    assert!((0.44..=0.51).contains(&x), "both people, not the one at the edge: {x}");
    assert!(best_centre(&[], vertical, 1.0).is_none());
}

#[test]
fn a_vertical_copy_follows_the_subject_and_leaves_the_original_alone() {
    let movie = tmp_dir("reframe").join("a.mov");
    make_movie(&movie, DemoScene::OceanSunset, 192, 108, 72);
    let mut s = Session::default();
    s.media_search.viewer = Some(Arc::new(Fixed(0.8)));
    let item = s.execute("file.import", json!({"paths": [movie.to_string_lossy()]})).unwrap()["items"][0].clone();
    let old = s.execute("file.newSequenceFromClip", json!({"items": [item]})).unwrap()["sequence"].as_u64().unwrap();
    let before = serde_json::to_string(s.active_sequence().unwrap()).unwrap();
    let r = s.execute("sequence.autoReframe.vertical", json!({"wait": true})).unwrap();
    assert_eq!((r["width"].as_u64(), r["height"].as_u64()), (Some(108), Some(192)), "{r}");
    let q = s.active_sequence().unwrap();
    assert_eq!((q.settings.width, q.settings.height), (108, 192));
    let motion = q.video_tracks[0].items[0].effect("motion").unwrap();
    let scale = motion.params["scale"].value_at(Tick::ZERO).as_f64().unwrap() / 100.0;
    assert!((scale - 192.0 / 108.0).abs() < 1e-3, "the picture fills the height: {scale}");
    // where the subject is on screen: in the frame, as near its middle as the picture reaches
    let x = motion.vec2_at("position", Tick::ZERO).x + (0.8 * 192.0 - motion.vec2_at("anchor", Tick::ZERO).x) * scale;
    assert!((x - 54.0).abs() < 1.0, "{x}");
    let first = s.project.sequence(filmcraft_project::ItemId(old)).unwrap();
    assert_eq!(serde_json::to_string(first).unwrap(), before);
    s.execute("edit.undo", json!({})).unwrap();
    assert!(s.project.sequences().count() == 1, "one undo takes the copy away");
}

#[test]
fn a_shape_the_sequence_has_already_and_a_missing_viewer_are_refused() {
    let movie = tmp_dir("reframe-refused").join("a.mov");
    make_movie(&movie, DemoScene::Dunes, 160, 90, 24);
    let mut s = Session::default();
    s.media_search.viewer = Some(Arc::new(Fixed(0.5)));
    let item = s.execute("file.import", json!({"paths": [movie.to_string_lossy()]})).unwrap()["items"][0].clone();
    s.execute("file.newSequenceFromClip", json!({"items": [item]})).unwrap();
    assert!(s.execute("sequence.autoReframe.wide", json!({"wait": true})).unwrap_err().to_string().contains("already"));
    assert!(s.execute("sequence.autoReframe", json!({"aspect": "banana"})).is_err());
    s.media_search.viewer = None;
    assert!(s.execute("sequence.autoReframe.vertical", json!({})).is_err());
}

/// The subject goes from left to right, as bright as the picture is: each picture is looked at once, in order.
struct Walks(std::sync::atomic::AtomicUsize);

impl Viewer for Walks {
    fn look(&self, _: Picture) -> std::result::Result<Sight, String> {
        Ok(Sight::default())
    }
    fn subjects(&self, _: Picture) -> std::result::Result<Vec<Seen>, String> {
        let n = self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Ok(vec![thing(0.3 + 0.1 * n as f64, 0.1, 1.0)])
    }
}

/// The copy's Position moves with the subject, from the clip's first frame to its last.
#[test]
fn the_crop_moves_with_a_subject_that_moves() {
    let movie = tmp_dir("reframe-walk").join("a.mov");
    make_movie(&movie, DemoScene::OceanSunset, 192, 108, 49);
    let mut s = Session::default();
    s.media_search.viewer = Some(Arc::new(Walks(Default::default())));
    let item = s.execute("file.import", json!({"paths": [movie.to_string_lossy()]})).unwrap()["items"][0].clone();
    s.execute("file.newSequenceFromClip", json!({"items": [item]})).unwrap();
    let r = s.execute("sequence.autoReframe.vertical", json!({"wait": true})).unwrap();
    assert!(r["sequence"].is_u64(), "{r}");
    let it = &s.active_sequence().unwrap().video_tracks[0].items[0];
    let motion = it.effect("motion").unwrap();
    assert!(motion.params["position"].keyframes.len() >= 2, "{:?}", motion.params["position"]);
    // five pictures, half a second apart: 0.3 to 0.7 of the width. On screen it stays in the middle of the frame.
    for (frame, subject) in [(0, 0.3), (24, 0.5), (48, 0.7)] {
        let t = it.source_time_at(it.start + Tick::from_seconds_f64(f64::from(frame) / 24.0));
        let x = motion.vec2_at("position", t).x + (subject * 192.0 - motion.vec2_at("anchor", t).x) * (192.0 / 108.0);
        assert!((x - 54.0).abs() < 2.0, "frame {frame}: {x}");
    }
}

/// The path through these places, half a second apart, in the picture's width.
fn way(places: &[f64]) -> Vec<(f64, f64)> {
    let points: Vec<_> = places.iter().enumerate().map(|(i, x)| (Tick::from_seconds_f64(i as f64 * 0.5), (*x, 0.5))).collect();
    let line = path(&points, Motion::named("default").unwrap(), Tick::from_seconds_f64(1.0 / 30.0));
    line.iter().map(|(t, c)| (t.seconds(), c.0)).collect()
}

/// Something that moves evenly is in the middle from the first frame to the last, not half a window behind.
#[test]
fn the_crop_does_not_lag_at_the_ends_of_a_shot() {
    let line = way(&[0.2, 0.3, 0.4, 0.5, 0.6]);
    assert_eq!(line.len(), 2, "one straight way: {line:?}");
    assert!((line[0].1 - 0.2).abs() < 1e-9 && (line[1].1 - 0.6).abs() < 1e-9, "{line:?}");
}

/// A cut to something elsewhere jumps in one frame; something fast is followed.
#[test]
fn a_cut_jumps_and_a_fast_subject_is_followed() {
    let line = way(&[0.2, 0.2, 0.2, 0.8, 0.8, 0.8]);
    let before = line.iter().filter(|p| p.0 < 1.49).all(|p| (p.1 - 0.2).abs() < 1e-9);
    let after = line.iter().filter(|p| p.0 > 1.49).all(|p| (p.1 - 0.8).abs() < 1e-9);
    assert!(before && after && line.iter().any(|p| (1.4..1.49).contains(&p.0)), "{line:?}");
    let line = way(&[0.1, 0.4, 0.7, 1.0]);
    assert_eq!(line.len(), 2, "no jumps: {line:?}");
}
