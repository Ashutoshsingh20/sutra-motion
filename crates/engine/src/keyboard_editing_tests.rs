//! The keyboard-only editing commands of `keyboard_editing`: what they do to the timeline, that one undo takes it back,
//! that locked tracks stay as they are, and when they are disabled.

use super::*;
use filmcraft_project::ParamValue;
use serde_json::json;

/// A 25 fps sequence with two video and two audio tracks, all targeted, and `n` one-second mattes in a row on V1.
fn mattes(n: usize) -> (Session, Vec<ClipId>) {
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"fps": 25, "width": 640, "height": 360, "video": 2, "audio": 2})).unwrap();
    let item = s.execute("file.newColorMatte", json!({"seconds": 1, "color": "#336699"})).unwrap()["item"].clone();
    for second in 0..n {
        s.execute("timeline.place", json!({"item": item, "track": "V1", "seconds": second})).unwrap();
    }
    let ids = s.active_sequence().unwrap().video_tracks[0].items.iter().map(|i| i.id).collect();
    (s, ids)
}

/// (start frame, frames) of the clips on V1.
fn v1(s: &Session) -> Vec<(i64, i64)> {
    let rate = s.sequence_rate();
    s.active_sequence().unwrap().video_tracks[0].items.iter().map(|i| (rate.frame_at(i.start), rate.frame_at(i.duration))).collect()
}

fn frame(s: &Session) -> i64 {
    s.sequence_rate().frame_at(s.playhead())
}

fn select(s: &mut Session, clips: &[ClipId]) {
    s.execute("timeline.select", json!({"clips": clips.iter().map(|c| c.0).collect::<Vec<_>>()})).unwrap();
}

#[test]
fn ten_frame_steps_move_the_playhead_and_stop_at_the_start() {
    let (mut s, _) = mattes(2);
    s.execute("playhead.set", json!({"frame": 7})).unwrap();
    s.execute("playhead.stepForward10", json!({})).unwrap();
    assert_eq!(frame(&s), 17);
    s.execute("playhead.stepBack10", json!({})).unwrap();
    assert_eq!(frame(&s), 7);
    s.execute("playhead.stepBack10", json!({})).unwrap();
    assert_eq!(frame(&s), 0);
}

#[test]
fn duplicate_puts_a_copy_after_the_clip_and_moves_later_clips() {
    let (mut s, clips) = mattes(3);
    let before = s.active_sequence().unwrap().clone();
    select(&mut s, &clips[1..2]);
    let r = s.execute("timeline.duplicate", json!({})).unwrap();
    assert_eq!(v1(&s), [(0, 25), (25, 25), (50, 25), (75, 25)], "the third clip moved right by the copy's length");
    let copy = ClipId(r["clips"][0].as_u64().unwrap());
    assert!(!clips.contains(&copy), "the copy is a clip of its own");
    assert_eq!(s.state.selection, [copy], "and is selected");
    assert_eq!(s.active_sequence().unwrap().find_item(clips[2]).unwrap().1.start, s.sequence_rate().tick_of(75));
    s.undo().unwrap();
    assert_eq!(*s.active_sequence().unwrap(), before, "one undo takes it back");

    s.execute("edit.deselectAll", json!({})).unwrap();
    assert!(!s.is_enabled("timeline.duplicate"));
}

/// The copies of a linked picture and sound are linked to each other, not to the originals.
#[test]
fn duplicate_links_the_copies_to_each_other() {
    let mut s = Session::default();
    s.execute("file.openDemoProject", json!({})).unwrap();
    let video = s.active_sequence().unwrap().video_tracks[0].items[0].clone();
    assert!(video.link.is_some(), "the demo's first clip has sound");
    select(&mut s, &[video.id]);
    let r = s.execute("timeline.duplicate", json!({})).unwrap();
    let seq = s.active_sequence().unwrap();
    let copies: Vec<_> = r["clips"].as_array().unwrap().iter().map(|c| seq.find_item(ClipId(c.as_u64().unwrap())).unwrap().1.clone()).collect();
    assert_eq!(copies.len(), 2, "picture and sound");
    assert_eq!(copies[0].link, copies[1].link);
    assert!(copies[0].link.is_some() && copies[0].link != video.link);
}

#[test]
fn duplicate_refuses_a_locked_track() {
    let (mut s, clips) = mattes(2);
    select(&mut s, &clips[..1]);
    s.execute("timeline.setTrack", json!({"track": "V1", "locked": true})).unwrap();
    let before = s.active_sequence().unwrap().clone();
    assert!(s.execute("timeline.duplicate", json!({})).is_err());
    assert_eq!(*s.active_sequence().unwrap(), before);
}

#[test]
fn lock_toggle_locks_the_targeted_tracks_only() {
    let (mut s, _) = mattes(1);
    s.execute("timeline.setTargeting", json!({"track": "V2", "targeted": false})).unwrap();
    let locks = |s: &Session| s.active_sequence().unwrap().all_tracks().map(|t| (t.name.clone(), t.locked)).collect::<Vec<_>>();
    let before = locks(&s);
    s.execute("timeline.toggleLockTargeted", json!({})).unwrap();
    let q = s.active_sequence().unwrap();
    assert!(q.video_tracks[0].locked && q.audio_tracks[0].locked && q.audio_tracks[1].locked);
    assert!(!q.video_tracks[1].locked, "V2 is not targeted");
    s.execute("timeline.toggleLockTargeted", json!({})).unwrap();
    assert_eq!(locks(&s), before, "again unlocks them");
    s.undo().unwrap();
    assert!(s.active_sequence().unwrap().video_tracks[0].locked, "undo is one step");
}

#[test]
fn sequence_tabs_go_round_and_keep_their_playheads() {
    let (mut s, _) = mattes(2);
    let first = s.state.active_sequence;
    s.execute("playhead.set", json!({"frame": 12})).unwrap();
    assert!(!s.is_enabled("sequence.nextTab"), "one sequence: nowhere to go");
    s.execute("file.newSequence", json!({"name": "B"})).unwrap();
    let second = s.state.active_sequence;
    s.execute("sequence.nextTab", json!({})).unwrap();
    assert_eq!(s.state.active_sequence, first, "past the last comes the first");
    assert_eq!(frame(&s), 12, "with its own playhead");
    s.execute("sequence.prevTab", json!({})).unwrap();
    assert_eq!(s.state.active_sequence, second);
}

/// Bypass turns the selected effect off and on, one undo step each, and leaves the clip's other effects alone.
#[test]
fn bypass_toggles_the_selected_effect() {
    let (mut s, clips) = mattes(1);
    let c = clips[0];
    select(&mut s, &clips);
    s.execute("effects.apply", json!({"clips": [c.0], "effect": "gaussian_blur"})).unwrap();
    s.execute("effects.apply", json!({"clips": [c.0], "effect": "black_white"})).unwrap();
    s.execute("effects.select", json!({"none": true})).unwrap();
    assert!(!s.is_enabled("effects.toggleSelected"), "nothing selected");
    s.execute("effects.select", json!({"clip": c.0, "effect": "gaussian_blur"})).unwrap();
    let on = |s: &Session, id: &str| s.active_sequence().unwrap().find_item(c).unwrap().1.effect(id).unwrap().enabled;
    assert_eq!(s.execute("effects.toggleSelected", json!({})).unwrap()["enabled"], false);
    assert!(!on(&s, "gaussian_blur") && on(&s, "black_white"));
    s.undo().unwrap();
    assert!(on(&s, "gaussian_blur"));
    s.execute("effects.toggleSelected", json!({})).unwrap();
    s.execute("effects.toggleSelected", json!({})).unwrap();
    assert!(on(&s, "gaussian_blur"));
}

#[test]
fn copied_effects_paste_onto_the_selected_clips() {
    let (mut s, clips) = mattes(3);
    let effects = |s: &Session, c: ClipId| {
        let it = s.active_sequence().unwrap().find_item(c).unwrap().1.clone();
        it.effects.iter().filter(|e| crate::clip_ops::is_attribute_effect(e)).map(|e| e.effect.clone()).collect::<Vec<_>>()
    };
    select(&mut s, &clips[..1]);
    assert!(!s.is_enabled("effects.copy"), "a clip without effects has none to copy");
    for effect in ["gaussian_blur", "black_white"] {
        s.execute("effects.apply", json!({"clips": [clips[0].0], "effect": effect})).unwrap();
    }
    // one selected effect: only that one
    s.execute("effects.select", json!({"clip": clips[0].0, "effect": "gaussian_blur"})).unwrap();
    s.execute("effects.copy", json!({})).unwrap();
    select(&mut s, &clips[1..]);
    let before = s.active_sequence().unwrap().clone();
    s.execute("effects.paste", json!({})).unwrap();
    assert_eq!(effects(&s, clips[1]), ["gaussian_blur"]);
    assert_eq!(effects(&s, clips[2]), ["gaussian_blur"]);
    s.undo().unwrap();
    assert_eq!(*s.active_sequence().unwrap(), before, "both clips in one undo step");

    // none selected: all the clip's effects
    s.execute("effects.select", json!({"none": true})).unwrap();
    select(&mut s, &clips[..1]);
    s.execute("effects.copy", json!({})).unwrap();
    select(&mut s, &clips[1..2]);
    s.execute("effects.paste", json!({})).unwrap();
    assert_eq!(effects(&s, clips[1]).len(), 2);

    // a clip on a locked track keeps its effects
    s.execute("timeline.setTrack", json!({"track": "V1", "locked": true})).unwrap();
    assert!(s.execute("effects.paste", json!({})).is_err());
    assert_eq!(effects(&s, clips[1]).len(), 2);
    s.execute("timeline.setTrack", json!({"track": "V1", "locked": false})).unwrap();

    // copying clips afterwards: the key is Paste Attributes again
    s.execute("edit.copy", json!({})).unwrap();
    assert!(!s.is_enabled("effects.paste") && s.is_enabled("edit.pasteAttributes"));
}

/// Copying Motion replaces the target's values rather than adding a second Motion.
#[test]
fn a_copied_motion_replaces_the_targets_values() {
    let (mut s, clips) = mattes(2);
    s.execute("effects.setParam", json!({"clip": clips[0].0, "effect": "motion", "param": "scale", "value": 42.0})).unwrap();
    select(&mut s, &clips[..1]);
    s.execute("effects.select", json!({"clip": clips[0].0, "effect": "motion"})).unwrap();
    s.execute("effects.copy", json!({})).unwrap();
    select(&mut s, &clips[1..]);
    s.execute("effects.paste", json!({})).unwrap();
    let it = s.active_sequence().unwrap().find_item(clips[1]).unwrap().1.clone();
    assert_eq!(it.effects.iter().filter(|e| e.effect == "motion").count(), 1);
    assert_eq!(it.effect("motion").unwrap().param("scale").unwrap().value, ParamValue::Float(42.0));
}

#[test]
fn keyframe_keys_add_and_visit_keyframes() {
    let (mut s, clips) = mattes(2);
    let c = clips[1];
    select(&mut s, &[c]);
    assert!(!s.is_enabled("effects.nextKeyframe"), "no keyframes yet");
    s.execute("effects.select", json!({"clip": c.0, "effect": "motion"})).unwrap();
    assert!(s.execute("effects.keyframeSelected", json!({})).is_err(), "nothing of Motion is animated");
    let key = |s: &mut Session, frame: i64| {
        s.execute("playhead.set", json!({"frame": frame})).unwrap();
        s.execute("effects.keyframeSelected", json!({})).unwrap()["added"].as_u64().unwrap()
    };
    s.execute("playhead.set", json!({"frame": 30})).unwrap();
    for param in ["scale", "rotation"] {
        s.execute("effects.toggleAnimation", json!({"clip": c.0, "effect": "motion", "param": param})).unwrap();
    }
    assert_eq!(key(&mut s, 40), 2, "both animated properties are keyed");
    assert_eq!(key(&mut s, 40), 0, "a second press on the frame removes nothing");
    let keys = |s: &Session| s.active_sequence().unwrap().find_item(c).unwrap().1.effect("motion").unwrap().param("scale").unwrap().keyframes.len();
    assert_eq!(keys(&s), 2);

    s.execute("playhead.set", json!({"frame": 0})).unwrap();
    for wanted in [30, 40, 40] {
        s.execute("effects.nextKeyframe", json!({})).unwrap();
        assert_eq!(frame(&s), wanted);
    }
    s.execute("effects.prevKeyframe", json!({})).unwrap();
    assert_eq!(frame(&s), 30);

    // outside the clip there is no frame to key
    s.execute("playhead.set", json!({"frame": 5})).unwrap();
    assert!(s.execute("effects.keyframeSelected", json!({})).is_err());
    s.undo().unwrap();
    assert_eq!(keys(&s), 1, "the two keys of one press were one undo step, and the press that added none was none");
}

/// The keyframe keys find a sped-up clip's keyframes at the frames the clip shows them.
#[test]
fn keyframe_navigation_follows_clip_speed() {
    let (mut s, clips) = mattes(1);
    select(&mut s, &clips);
    s.execute("clip.speedDuration", json!({"speed": 50.0})).unwrap();
    s.execute("playhead.set", json!({"frame": 20})).unwrap();
    s.execute("effects.toggleAnimation", json!({"clip": clips[0].0, "effect": "motion", "param": "scale"})).unwrap();
    s.execute("playhead.set", json!({"frame": 0})).unwrap();
    s.execute("effects.nextKeyframe", json!({})).unwrap();
    assert_eq!(frame(&s), 20);
}

/// Next and previous angle walk the cameras in the order the multi-camera view shows them and go round.
#[test]
fn angle_steps_switch_the_clip_at_the_playhead() {
    // two cameras: a sequence with a clip on each of two video tracks, nested and turned multi-camera
    let (mut s, _) = mattes(1);
    let source = s.state.active_sequence.unwrap();
    let matte = s.active_sequence().unwrap().video_tracks[0].items[0].item;
    s.execute("timeline.place", json!({"item": matte.0, "track": "V2", "seconds": 0})).unwrap();
    s.execute("file.newSequence", json!({"name": "Cut", "fps": 25})).unwrap();
    assert!(!s.is_enabled("multicam.nextAngle"), "no multi-camera clip yet");
    s.execute("timeline.place", json!({"item": source.0, "track": "V1", "seconds": 0})).unwrap();
    let clip = s.active_sequence().unwrap().video_tracks[0].items[0].id;
    select(&mut s, &[clip]);
    s.execute("clip.multicamEnable", json!({"enabled": true})).unwrap();
    s.execute("playhead.set", json!({"frame": 3})).unwrap();

    let angle = |s: &Session| s.active_sequence().unwrap().find_item(clip).unwrap().1.multicam.unwrap().angle;
    let start = angle(&s);
    s.execute("multicam.nextAngle", json!({})).unwrap();
    let next = angle(&s);
    assert_ne!(next, start);
    s.execute("multicam.nextAngle", json!({})).unwrap();
    assert_eq!(angle(&s), start, "two cameras: the next of the last is the first");
    s.execute("multicam.prevAngle", json!({})).unwrap();
    assert_eq!(angle(&s), next);
    s.undo().unwrap();
    assert_eq!(angle(&s), start, "each switch is an undo step");
}

/// None of the commands changes a sequence without video or sound, and each says why it is off.
#[test]
fn commands_are_disabled_without_what_they_need() {
    let s = Session::default();
    for c in crate::keyboard_editing::commands() {
        let why = (c.enabled)(&s).expect_err(c.id);
        assert!(!why.is_empty(), "{}", c.id);
    }
}
