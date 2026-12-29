//! Footage search with a made-up viewer: it says what the picture's brightness is, so every answer is known.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use filmcraft_time::Tick;
use serde_json::{Value, json};

use crate::Session;
use crate::media_search::{Sight, Viewer};
use crate::media_test_util::{make_movie, tmp_dir};
use crate::smart_mask::segment::Picture;
use filmcraft_media::generators::DemoScene;

/// Calls a dark picture "night sky" and a bright one "beach", with a sign in the bright ones.
#[derive(Default)]
struct Brightness(AtomicUsize);

impl Viewer for Brightness {
    fn look(&self, p: Picture) -> std::result::Result<Sight, String> {
        self.0.fetch_add(1, Ordering::Relaxed);
        assert!(p.is_sound());
        let mean = p.rgba.chunks(4).map(|c| f32::from(c[0]) + f32::from(c[1]) + f32::from(c[2])).sum::<f32>() / (p.w * p.h) as f32 / 765.0;
        let bright = mean > 0.3;
        Ok(Sight {
            labels: vec![(if bright { "beach" } else { "night sky" }.into(), 0.8), ("doubtful thing".into(), 0.01)],
            text: if bright { vec!["Welcome to Goa".into()] } else { Vec::new() },
            print: if bright { vec![1.0, 0.0, 0.2] } else { vec![0.0, 1.0, 0.0] },
        })
    }
}

fn session(name: &str) -> (Session, Arc<Brightness>, Vec<u64>) {
    let dir = tmp_dir(name);
    let viewer = Arc::new(Brightness::default());
    // a cache of its own: what is known about a clip goes by its content, and the other tests here use the same clips
    let mut s = Session { prefs_path: Some(dir.join("prefs.json")), ..Session::default() };
    s.media_search.viewer = Some(viewer.clone());
    let paths: Vec<String> = [("sea.mov", DemoScene::OceanSunset), ("city.mov", DemoScene::CityNight)]
        .into_iter()
        .map(|(file, scene)| {
            let path = dir.join(file);
            make_movie(&path, scene, 128, 72, 24 * 5);
            path.to_string_lossy().into_owned()
        })
        .collect();
    let r = s.execute("file.import", json!({"paths": paths})).unwrap();
    let items = r["items"].as_array().unwrap().iter().filter_map(Value::as_u64).collect();
    (s, viewer, items)
}

fn hits(s: &mut Session, query: &str) -> Vec<(u64, String)> {
    let r = s.execute("footage.search", json!({"query": query})).unwrap();
    r["hits"].as_array().unwrap().iter().map(|h| (h["item"].as_u64().unwrap(), h["kind"].as_str().unwrap().to_string())).collect()
}

#[test]
fn clips_are_looked_through_once_and_found_by_what_they_show() {
    let (mut s, viewer, items) = session("media-search");
    assert!(hits(&mut s, "sky").is_empty(), "nothing was looked at yet");
    let r = s.execute("footage.analyze", json!({"wait": true})).unwrap();
    assert_eq!(r["clips"], json!(2));
    let looked = viewer.0.load(Ordering::Relaxed);
    assert_eq!(looked, 4, "two moments in each five-second clip");
    let st = s.execute("footage.status", json!({})).unwrap();
    assert_eq!((st["clips"].as_u64(), st["analyzed"].as_u64()), (Some(2), Some(2)));

    let night = hits(&mut s, "Night");
    assert!(night.iter().any(|(item, kind)| *item == items[1] && kind == "visual"), "{night:?}");
    assert!(hits(&mut s, "doubtful").is_empty(), "what the viewer is not sure of is not kept");
    assert_eq!(hits(&mut s, "city"), [(items[1], "name".to_string())], "by name");
    assert!(hits(&mut s, "").is_empty() && hits(&mut s, "zebra").is_empty());

    // again: nothing to do, and nothing is looked at
    let r = s.execute("footage.analyze", json!({"wait": true})).unwrap();
    assert_eq!((r["clips"].as_u64(), viewer.0.load(Ordering::Relaxed)), (Some(0), looked));
}

#[test]
fn neighbouring_moments_are_one_result_and_times_stay_inside_the_clip() {
    let (mut s, _, items) = session("media-search-range");
    s.execute("footage.analyze", json!({"wait": true})).unwrap();
    let r = s.execute("footage.search", json!({"query": "sky", "kinds": ["visual"], "items": [items[1]]})).unwrap();
    let all = r["hits"].as_array().unwrap();
    assert_eq!(all.len(), 1, "{all:?}");
    let (start, end) = (all[0]["start"].as_i64().unwrap(), all[0]["end"].as_i64().unwrap());
    assert!(start == 0 && end > Tick::from_seconds_f64(3.0).0 && end <= Tick::from_seconds_f64(5.0).0 + 1, "{start} {end}");
}

#[test]
fn spoken_words_and_notes_are_found_where_they_are() {
    let (mut s, _, items) = session("media-search-spoken");
    let word = |text: &str, at: f64| json!({"text": text, "start": Tick::from_seconds_f64(at).0, "end": Tick::from_seconds_f64(at + 0.4).0});
    let transcript = json!({"language": "en", "speakers": [], "words": [word("The", 1.0), word("launch", 1.5), word("date,", 2.0), word("finally.", 2.5)]});
    s.execute("transcript.set", json!({"item": items[0], "transcript": transcript})).unwrap();
    let r = s.execute("footage.search", json!({"query": "launch date"})).unwrap();
    let hit = &r["hits"][0];
    assert_eq!((hit["kind"].as_str(), hit["start"].as_i64()), (Some("spoken"), Some(Tick::from_seconds_f64(1.5).0)));
    assert!(hits(&mut s, "date launch").is_empty(), "the words in another order are another phrase");
}

#[test]
fn similar_shots_leave_out_the_shot_itself() {
    let (mut s, _, items) = session("media-search-similar");
    s.execute("footage.analyze", json!({"wait": true})).unwrap();
    let r = s.execute("footage.findSimilar", json!({"item": items[1], "time": Tick::from_seconds_f64(1.0).0})).unwrap();
    for h in r["hits"].as_array().unwrap() {
        assert!(h["item"] != json!(items[1]) || h["start"].as_i64().unwrap() > Tick::from_seconds_f64(1.0).0, "{h}");
    }
}

#[test]
fn without_a_viewer_it_says_so_and_still_finds_names() {
    let (mut s, _, items) = session("media-search-no-viewer");
    s.media_search.viewer = None;
    assert!(s.execute("footage.analyze", json!({})).is_err());
    assert_eq!(hits(&mut s, "sea"), [(items[0], "name".to_string())]);
}
