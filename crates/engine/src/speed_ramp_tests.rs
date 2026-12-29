//! Time Remapping keyframes through the commands: the clip takes the length its ramp plays it in, its
//! sound follows, and every change is one undo step.

use std::sync::Arc;

use filmcraft_project::{ClipId, TrackItem};
use filmcraft_time::Tick;
use serde_json::{Value, json};

use crate::Session;

/// One clip of 48 media frames (media 48 to 96) at frame 0 with its linked sound, and `next` frames
/// later another: [(picture, sound); 2].
fn clips(s: &mut Session, next: i64) -> [(ClipId, ClipId); 2] {
    s.execute("file.openDemoProject", json!({})).unwrap();
    s.execute("file.newSequence", json!({"name": "Ramp", "video": 1, "audio": 1})).unwrap();
    let rate = s.sequence_rate();
    let item = s.project.items.values().find(|i| i.has_video() && i.has_audio() && i.as_media().is_some()).map(|i| i.id).unwrap();
    for frame in [0, next] {
        s.execute("timeline.place", json!({"item": item.0, "frame": frame, "sourceIn": rate.tick_of(48).0, "duration": rate.tick_of(48).0})).unwrap();
    }
    let q = s.active_sequence().unwrap();
    [0, 1].map(|n| (q.video_tracks[0].items[n].id, q.audio_tracks[0].items[n].id))
}

fn it(s: &Session, c: ClipId) -> TrackItem {
    s.active_sequence().unwrap().find_item(c).unwrap().1.clone()
}

fn f(s: &Session, frame: i64) -> Tick {
    s.sequence_rate().tick_of(frame)
}

/// A speed keyframe at timeline frame `at`.
fn set(s: &mut Session, c: ClipId, at: i64, percent: f64, interp: &str) -> Value {
    let p = json!({"clip": c.0, "effect": "time_remap", "param": "speed", "value": percent, "frame": at, "keyframe": true, "interp": interp});
    s.execute("effects.setParam", p).unwrap()
}

/// Each command changes keyframes, length and sound together, in one undo step.
#[test]
fn speed_keyframes_fit_the_clip_and_its_sound_in_one_undo_step() {
    let mut s = Session::default();
    let [(v, a), (next, _)] = clips(&mut s, 480);
    set(&mut s, v, 0, 100.0, "hold");
    assert_eq!(it(&s, v).duration, f(&s, 48), "100 % changes nothing");
    let (before, undo) = (s.project.clone(), s.history.undo.len());
    // media 48..72 at 100 %, 72..96 at 300 %
    set(&mut s, v, 24, 300.0, "hold");
    let (picture, sound) = (it(&s, v), it(&s, a));
    assert_eq!((picture.duration, picture.source_in, picture.source_out()), (f(&s, 32), f(&s, 48), f(&s, 96)));
    assert_eq!((sound.start, sound.duration, sound.source_in), (picture.start, picture.duration, picture.source_in));
    for t in [0, 23, 24, 25, 31] {
        assert_eq!(sound.source_time_at(f(&s, t)), picture.source_time_at(f(&s, t)));
    }
    assert_eq!(picture.source_time_at(f(&s, 25)), f(&s, 75));
    assert_eq!(it(&s, next).start, f(&s, 480), "nothing ripples");
    assert_eq!(s.history.undo.len(), undo + 1);
    let after = s.project.clone();
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(*s.project, *before);
    s.execute("edit.redo", json!({})).unwrap();
    assert_eq!(*s.project, *after);
    // the keyframe lies on the footage, wherever the clip plays it
    let key = picture.ramp_param().unwrap().keyframes[1].time;
    assert_eq!(key, f(&s, 72));
    // taking it away, switching the effect off or its stopwatch off gives the length back
    s.execute("effects.deleteKeyframe", json!({"clip": v.0, "effect": "time_remap", "param": "speed", "mediaTime": key.0})).unwrap();
    assert_eq!((it(&s, v).duration, it(&s, a).duration), (f(&s, 48), f(&s, 48)));
    set(&mut s, v, 24, 300.0, "hold");
    let index = it(&s, v).effects.iter().position(|e| e.effect == "time_remap").unwrap();
    s.execute("effects.toggleEnabled", json!({"clip": v.0, "index": index})).unwrap();
    assert_eq!((it(&s, v).duration, it(&s, a).duration), (f(&s, 48), f(&s, 48)), "switched off, the ramp does nothing");
    s.execute("effects.toggleEnabled", json!({"clip": v.0, "index": index})).unwrap();
    assert_eq!((it(&s, v).duration, it(&s, a).duration), (f(&s, 32), f(&s, 32)));
    s.execute("effects.toggleAnimation", json!({"clip": v.0, "effect": "time_remap", "param": "speed"})).unwrap();
    assert_eq!((it(&s, v).duration, it(&s, a).duration), (f(&s, 48), f(&s, 48)));
    assert!(it(&s, a).effect("time_remap").is_none());
}

/// Dragging a value writes the keyframe where the drag began, though the media moves under the
/// playhead; passes over a neighbour cost nothing; and it is one undo step.
#[test]
fn dragging_a_speed_keeps_one_keyframe_and_the_media() {
    let mut s = Session::default();
    let [(v, a), _] = clips(&mut s, 60);
    set(&mut s, v, 0, 100.0, "linear");
    let before = s.project.clone();
    let undo = s.history.undo.len();
    s.set_playhead(f(&s, 30));
    for (i, percent) in [120.0, 200.0, 40.0, 5.0, 60.0, 250.0, 100.0].into_iter().enumerate() {
        let p = json!({"clip": v.0, "effect": "time_remap", "param": "speed", "value": percent, "merge": true, "begin": i == 0});
        s.execute("effects.setParam", p).unwrap();
        let picture = it(&s, v);
        let keys: Vec<Tick> = picture.ramp_param().unwrap().keyframes.iter().map(|k| k.time).collect();
        assert_eq!(keys, [f(&s, 48), f(&s, 78)], "{percent}");
        assert!(picture.end() <= f(&s, 60) && it(&s, a).duration == picture.duration);
    }
    assert_eq!((it(&s, v).duration, it(&s, a).duration), (f(&s, 48), f(&s, 48)), "back at 100 %, the whole clip is back");
    assert_eq!(s.history.undo.len(), undo + 1);
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(*s.project, *before);
}

/// The frames of V1 and A1 as media ticks.
fn shown(s: &Session, frames: i64) -> Vec<[Option<Tick>; 2]> {
    let q = s.active_sequence().unwrap();
    let at = |t: &filmcraft_project::Track, n: i64| t.item_at(f(s, n)).map(|i| i.source_time_at(f(s, n)));
    (0..frames).map(|n| [at(&q.video_tracks[0], n), at(&q.audio_tracks[0], n)]).collect()
}

#[test]
fn cutting_a_ramped_pair_changes_no_frame_and_undoes() {
    let mut s = Session::default();
    let [(v, _), _] = clips(&mut s, 480);
    set(&mut s, v, 0, 40.0, "bezier");
    set(&mut s, v, 40, 350.0, "linear");
    set(&mut s, v, 18, 90.0, "bezier");
    assert_eq!(it(&s, v).ramp_param().unwrap().keyframes.len(), 3);
    let frames = s.sequence_rate().frame_at(it(&s, v).duration);
    assert!(frames > 20, "{frames}");
    let (whole, before) = (shown(&s, 200), s.project.clone());
    for frame in [frames / 5, frames / 2, frames / 2 + 1, frames - 2] {
        s.execute("sequence.addEditAllTracks", json!({"frame": frame})).unwrap();
    }
    assert_eq!(s.active_sequence().unwrap().video_tracks[0].items.len(), 6);
    for (n, (a, b)) in whole.iter().zip(shown(&s, 200)).enumerate() {
        for (a, b) in a.iter().zip(b) {
            assert!(a.is_some() == b.is_some() && a.zip(b).is_none_or(|(a, b)| (a - b).0.abs() <= 1), "frame {n}: {a:?} {b:?}");
        }
    }
    for _ in 0..4 {
        s.execute("edit.undo", json!({})).unwrap();
    }
    assert!(Arc::ptr_eq(&s.project, &before) || *s.project == *before);
}

/// Moving keyframes of any effect by timeline time follows the ramp.
#[test]
fn keyframes_move_along_the_ramp() {
    let mut s = Session::default();
    let [(v, _), _] = clips(&mut s, 480);
    set(&mut s, v, 0, 100.0, "hold");
    set(&mut s, v, 24, 300.0, "hold");
    for frame in [10, 28] {
        s.execute("effects.setParam", json!({"clip": v.0, "effect": "opacity", "param": "opacity", "value": 50, "frame": frame, "keyframe": true})).unwrap();
    }
    let index = it(&s, v).effects.iter().position(|e| e.effect == "opacity").unwrap();
    let times = |s: &Session| it(s, v).effect("opacity").unwrap().param("opacity").unwrap().keyframes.iter().map(|k| k.time).collect::<Vec<_>>();
    assert_eq!(times(&s), [f(&s, 58), f(&s, 84)]);
    let keys: Vec<Value> = times(&s).iter().map(|t| json!({"clip": v.0, "effect": index, "param": "opacity", "time": t.0})).collect();
    s.execute("effects.moveKeyframes", json!({"keyframes": keys, "delta": f(&s, 2).0})).unwrap();
    assert_eq!(times(&s), [f(&s, 60), f(&s, 90)], "two frames later on the timeline: 2 and 6 frames of media");
}
