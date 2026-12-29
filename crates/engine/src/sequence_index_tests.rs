use filmcraft_media::generators::DemoScene;
use serde_json::{Value, json};

use crate::Session;
use crate::media_test_util::{make_movie, tmp_dir};

/// Two clips a frame apart, one of them with an effect.
fn session() -> (Session, std::path::PathBuf) {
    let dir = tmp_dir("sequence-index");
    let movie = dir.join("beach, day.mov");
    make_movie(&movie, DemoScene::OceanSunset, 64, 36, 48);
    let mut s = Session::default();
    let item = s.execute("file.import", json!({"paths": [movie.to_string_lossy()]})).unwrap()["items"][0].clone();
    s.execute("file.newSequenceFromClip", json!({"items": [item]})).unwrap();
    let at = s.sequence_rate().tick_of(49).0;
    s.execute("timeline.place", json!({"item": item, "track": "V1", "time": at})).unwrap();
    let clip = s.active_sequence().unwrap().video_tracks[0].items[0].id.0;
    s.execute("effects.apply", json!({"clips": [clip], "effect": "gaussian_blur"})).unwrap();
    (s, dir)
}

fn index(s: &mut Session, p: Value) -> Vec<Value> {
    s.execute("sequence.index", p).unwrap()["rows"].as_array().unwrap().clone()
}

#[test]
fn clips_gaps_and_effects_are_rows_that_can_be_filtered() {
    let (mut s, _) = session();
    let all = index(&mut s, json!({}));
    assert_eq!(all.iter().filter(|r| r["kind"] == "video").count(), 2, "{all:?}");
    let flash = index(&mut s, json!({"filter": "flash"}));
    assert!(!flash.is_empty() && flash.iter().all(|r| r["kind"] == "gap"), "the frame between the clips: {flash:?}");
    let effects = index(&mut s, json!({"filter": "effects"}));
    assert_eq!(effects.len(), 1);
    assert_eq!(index(&mut s, json!({"query": "beach v1"})).len(), 2, "every word somewhere in the row");
    assert!(index(&mut s, json!({"query": "beach v7"})).is_empty());
    assert!(s.execute("sequence.index", json!({"filter": "nonsense"})).is_err());
}

#[test]
fn the_exported_table_keeps_commas_and_does_not_hold_formulas() {
    let (mut s, dir) = session();
    let clip = s.active_sequence().unwrap().video_tracks[0].items[1].id.0;
    s.execute("clip.rename", json!({"clip": clip, "name": "=SUM(A1)"})).unwrap();
    let path = dir.join("index.csv").to_string_lossy().into_owned();
    s.execute("sequence.exportIndex", json!({"path": path})).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.starts_with("Name,Type,Track"), "{text}");
    assert!(text.contains("\"beach, day.mov\""), "{text}");
    assert!(text.contains("'=SUM(A1)") && !text.contains("\n=SUM"), "{text}");
}
