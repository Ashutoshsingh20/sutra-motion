//! Render and Replace: the picture and the sound are the same before and after, transparency and
//! transitions included; restoring gives the project back; nothing changes until the files are done.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use filmcraft_media::DemoScene;
use filmcraft_project::{ClipId, ItemId, Project, TrackItem};
use filmcraft_time::Tick;
use serde_json::{Value, json};

use crate::Session;
use crate::media_test_util::{frame_rgba, make_movie, psnr, session_with, tmp_dir};

const W: u32 = 320;
const H: u32 = 180;

/// Two movies of 48 frames, one after the other on V1 and A1, and the folder they are in.
fn two_movies(name: &str) -> (Session, Vec<ClipId>, PathBuf) {
    let dir = tmp_dir(name);
    let (a, b) = (dir.join("One.mov"), dir.join("Two.mov"));
    make_movie(&a, DemoScene::Forest, W, H, 48);
    make_movie(&b, DemoScene::Dunes, W, H, 48);
    let (mut s, ..) = session_with(&[&a, &b]);
    let ids = |s: &Session, video: bool| -> Vec<ClipId> {
        let q = s.active_sequence().unwrap();
        let tracks = if video { &q.video_tracks } else { &q.audio_tracks };
        tracks[0].items.iter().map(|i| i.id).collect()
    };
    let clips = ids(&s, true);
    for (v, a) in clips.iter().zip(ids(&s, false)) {
        s.execute("clip.link", json!({"clips": [v.0, a.0]})).unwrap();
    }
    (s, clips, dir)
}

fn clip(s: &Session, c: ClipId) -> TrackItem {
    s.active_sequence().unwrap().find_item(c).unwrap().1.clone()
}

fn render(s: &mut Session, clips: &[ClipId], dir: &Path, more: Value) -> Value {
    let mut p = json!({"clips": clips.iter().map(|c| c.0).collect::<Vec<_>>(), "folder": dir.join("out").to_string_lossy(), "wait": true});
    for (k, v) in more.as_object().unwrap() {
        p[k] = v.clone();
    }
    s.execute("clip.renderAndReplace", p).unwrap()
}

/// The project with its id counter set aside: a restored project has only handed out more ids.
fn content(s: &Session) -> Project {
    Project { next_id: 0, ..(*s.project).clone() }
}

fn frames(s: &mut Session, at: impl IntoIterator<Item = i64>) -> Vec<Vec<u8>> {
    at.into_iter().map(|f| frame_rgba(s, f, 1.0).2).collect()
}

/// The lowest PSNR between two runs of frames.
fn worst(a: &[Vec<u8>], b: &[Vec<u8>]) -> f64 {
    a.iter().zip(b).map(|(a, b)| psnr(a, b)).fold(f64::INFINITY, f64::min)
}

fn sound(s: &Session, frames: usize) -> Vec<Vec<f32>> {
    let provider = s.media.provider(s.project.clone(), s.services.clone());
    filmcraft_render::audio::mix_sequence(&s.project, s.active_sequence().unwrap(), 0, frames, &provider).channels
}

fn files(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> =
        std::fs::read_dir(dir.join("out")).map(|d| d.map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect()).unwrap_or_default();
    v.sort();
    v
}

/// Blur, animated Color Grading, a moving and scaled picture: what a slow clip looks like.
fn dress(s: &mut Session, c: ClipId) {
    for e in ["gaussian_blur", "lumetri"] {
        s.execute("effects.apply", json!({"clips": [c.0], "effect": e})).unwrap();
    }
    let index = |s: &Session, id: &str| clip(s, c).effects.iter().position(|e| e.effect == id).unwrap();
    let (blur, grade) = (index(s, "gaussian_blur"), index(s, "lumetri"));
    s.execute("effects.setParam", json!({"clip": c.0, "effect": blur, "param": "blurriness", "value": 6.0})).unwrap();
    let start = clip(s, c).start;
    let rate = s.sequence_rate();
    for (effect, param, a, b) in [(json!(grade), "exposure", 0.0, 1.0), (json!("motion"), "scale", 100.0, 70.0), (json!("motion"), "rotation", 0.0, 25.0)] {
        s.set_playhead(start);
        s.execute("effects.toggleAnimation", json!({"clip": c.0, "effect": effect, "param": param})).unwrap();
        s.execute("effects.setParam", json!({"clip": c.0, "effect": effect, "param": param, "value": a})).unwrap();
        s.set_playhead(start + rate.tick_of(30));
        s.execute("effects.setParam", json!({"clip": c.0, "effect": effect, "param": param, "value": b})).unwrap();
    }
}

#[test]
fn picture_and_sound_stay_and_restoring_gives_the_project_back() {
    let (mut s, c, dir) = two_movies("render-same");
    dress(&mut s, c[0]);
    let source = std::fs::read(dir.join("One.mov")).unwrap();
    let before = content(&s);
    let (picture, audio) = (frames(&mut s, 0..96), sound(&s, 4 * 48_000));
    assert!(audio.iter().flatten().any(|v| v.abs() > 0.01), "the movies have sound");
    let audio_clips = s.active_sequence().unwrap().audio_tracks[0].items.clone();

    let r = render(&mut s, &[c[0]], &dir, json!({"handles": 0}));
    let now = clip(&s, c[0]);
    let path = r["replaced"][0]["path"].as_str().unwrap().to_string();
    assert!(path.ends_with("One Rendered.mov") && Path::new(&path).is_file(), "{r}");
    assert!(now.effects.iter().all(|e| e.def().unwrap().intrinsic), "the effects are in the file");
    let same = worst(&picture, &frames(&mut s, 0..96));
    eprintln!("blur, grade and motion: at least {same:.1} dB over 96 frames");
    assert!(same > 44.0, "{same} dB");
    // the sound was not rendered: the same clips, linked as before, and the same samples
    assert_eq!(s.active_sequence().unwrap().audio_tracks[0].items, audio_clips);
    assert!(now.link.is_some() && now.link == audio_clips[0].link);
    assert_eq!(sound(&s, 4 * 48_000), audio);
    assert_eq!(std::fs::read(dir.join("One.mov")).unwrap(), source, "the footage is untouched");

    // one undo step, and back again
    let rendered = content(&s);
    assert_eq!(s.undo().as_deref(), Some("Render and Replace"));
    assert_eq!(content(&s), before);
    s.redo();
    assert_eq!(content(&s), rendered);

    // it survives saving, and Remove Unused keeps what restoring needs
    let file = dir.join("saved.sutramotion").to_string_lossy().into_owned();
    s.execute("file.saveAs", json!({"path": file})).unwrap();
    s.execute("file.open", json!({"path": file, "force": true})).unwrap();
    s.execute("edit.removeUnused", json!({})).unwrap();
    s.execute("clip.restoreUnrendered", json!({"clips": [c[0].0]})).unwrap();
    assert_eq!(clip(&s, c[0]), before_clip(&before, c[0]));
    assert_eq!(frames(&mut s, [0, 17, 40, 60]), [0, 17, 40, 60].map(|f| picture[f].clone()));

    // and without the save, the whole project is what it was
    let (mut s, c, dir) = two_movies("render-restore");
    dress(&mut s, c[0]);
    let before = content(&s);
    render(&mut s, &c, &dir, json!({"handles": 12}));
    s.execute("clip.restoreUnrendered", json!({"clips": c.iter().map(|c| c.0).collect::<Vec<_>>()})).unwrap();
    assert_eq!(content(&s), before);
    assert_eq!(s.undo().as_deref(), Some("Restore Unrendered"));
    assert_eq!(s.project.rendered.len(), 2);
}

fn before_clip(p: &Project, c: ClipId) -> TrackItem {
    p.sequences().find_map(|q| q.as_sequence().unwrap().find_item(c)).unwrap().1.clone()
}

/// A picture that is partly see-through, turned, at 60 % and in Multiply, over another clip.
#[test]
fn transparency_and_blend_mode_are_kept() {
    let (mut s, c, dir) = two_movies("render-alpha");
    s.execute("sequence.addTracks", json!({"video": 1})).unwrap();
    let track = s.active_sequence().unwrap().video_tracks[1].id;
    s.execute("timeline.move", json!({"moves": [{"clip": c[1].0, "track": track.0, "time": 0}], "linked": false})).unwrap();
    for (param, value) in [("scale", json!(60.0)), ("rotation", json!(20.0))] {
        s.execute("effects.setParam", json!({"clip": c[1].0, "effect": "motion", "param": param, "value": value})).unwrap();
    }
    for (param, value) in [("opacity", json!(60.0)), ("blend", json!("Multiply"))] {
        s.execute("effects.setParam", json!({"clip": c[1].0, "effect": "opacity", "param": param, "value": value})).unwrap();
    }
    s.execute("masks.add", json!({"clip": c[1].0, "effect": "opacity", "shape": "ellipse"})).unwrap();
    let at = [0, 11, 30, 47];
    let picture = frames(&mut s, at);
    let r = render(&mut s, &[c[1]], &dir, json!({}));
    assert_eq!(r["flattened"], json!([]));
    let item = s.project.item(clip(&s, c[1]).item).unwrap().as_media().unwrap().info.clone();
    assert!(item.video.unwrap().has_alpha, "a clip that lets the track below through gets a file with alpha");
    let same = worst(&picture, &frames(&mut s, at));
    eprintln!("mask, opacity, rotation, Multiply: at least {same:.1} dB");
    assert!(same > 44.0, "{same} dB");
    // the picture below is opaque edge to edge: no alpha needed
    render(&mut s, &[c[0]], &dir, json!({}));
    assert!(!s.project.item(clip(&s, c[0]).item).unwrap().as_media().unwrap().info.video.as_ref().unwrap().has_alpha);
    // a format without transparency says that it flattens
    s.undo();
    s.undo();
    assert_eq!(render(&mut s, &[c[1]], &dir, json!({"preset": "prores_hq"}))["flattened"], json!([c[1].0]));
}

/// Speed, reverse and a dissolve that shows material beyond both edges.
#[test]
fn speed_changes_and_transitions_look_the_same() {
    let (mut s, c, dir) = two_movies("render-speed");
    // leave media beyond the cut on both sides
    s.execute("timeline.trim", json!({"clip": c[0].0, "edge": "out", "mode": "ripple", "deltaFrames": -12})).unwrap();
    s.execute("timeline.trim", json!({"clip": c[1].0, "edge": "in", "mode": "ripple", "deltaFrames": 12})).unwrap();
    s.execute("sequence.applyVideoTransition", json!({"clip": c[1].0, "effect": "cross_dissolve", "edge": "in", "frames": 10})).unwrap();
    let end = s.active_sequence().unwrap().duration();
    let n = s.sequence_rate().frame_at(end);
    let picture = frames(&mut s, 0..n);
    render(&mut s, &c, &dir, json!({"handles": 0}));
    let same = worst(&picture, &frames(&mut s, 0..n));
    eprintln!("cut with a dissolve: at least {same:.1} dB over {n} frames");
    assert!(same > 44.0, "{same} dB");

    let (mut s, c, dir) = two_movies("render-reverse");
    s.execute("clip.speedDuration", json!({"clips": [c[0].0], "speed": 60, "reverse": true, "ripple": true})).unwrap();
    s.execute("clip.speedDuration", json!({"clips": [c[1].0], "speed": 150, "ripple": true})).unwrap();
    let n = s.sequence_rate().frame_at(s.active_sequence().unwrap().duration());
    let (picture, audio) = (frames(&mut s, 0..n), sound(&s, 4 * 48_000));
    let before = content(&s);
    render(&mut s, &c, &dir, json!({"handles": 5}));
    let same = worst(&picture, &frames(&mut s, 0..n));
    eprintln!("60 % reversed, then 150 %: at least {same:.1} dB over {n} frames");
    assert!(same > 44.0, "{same} dB");
    assert_eq!(sound(&s, 4 * 48_000), audio);
    s.execute("clip.restoreUnrendered", json!({"clips": c.iter().map(|c| c.0).collect::<Vec<_>>()})).unwrap();
    assert_eq!(content(&s), before);
}

/// The rendered clip was cut, moved and pulled out into its handle: restoring keeps that edit.
#[test]
fn restoring_follows_the_edits_made_since() {
    let (mut s, c, dir) = two_movies("render-edits");
    s.execute("timeline.trim", json!({"clip": c[0].0, "edge": "in", "mode": "ripple", "deltaFrames": 10})).unwrap();
    s.execute("timeline.trim", json!({"clip": c[0].0, "edge": "out", "mode": "ripple", "deltaFrames": -8})).unwrap();
    dress(&mut s, c[0]);
    // the same edits on a clip that was never rendered show what restoring should give
    let edit = |s: &mut Session| -> Vec<ClipId> {
        s.execute("timeline.trim", json!({"clip": c[0].0, "edge": "in", "mode": "ripple", "deltaFrames": -4})).unwrap();
        s.set_playhead(s.sequence_rate().tick_of(20));
        s.execute("sequence.addEdit", json!({})).unwrap();
        s.active_sequence().unwrap().video_tracks[0].items.iter().take(2).map(|i| i.id).collect()
    };
    let before = s.project.clone();
    edit(&mut s);
    let want: Vec<TrackItem> = s.active_sequence().unwrap().video_tracks[0].items.clone();
    let picture = frames(&mut s, [0, 5, 19, 20, 30]);
    while !Arc::ptr_eq(&s.project, &before) {
        s.undo().unwrap();
    }
    render(&mut s, &[c[0]], &dir, json!({"handles": 6}));
    let pieces = edit(&mut s);
    let same = worst(&picture, &frames(&mut s, [0, 5, 19, 20, 30]));
    eprintln!("cut and pulled into the handle: at least {same:.1} dB");
    assert!(same > 44.0, "the handle holds the footage beyond the clip's edge: {same} dB");
    s.execute("clip.restoreUnrendered", json!({"clips": [pieces[0].0]})).unwrap();
    assert_eq!(s.project.rendered.len(), 1, "the other piece still shows the file");
    s.execute("clip.restoreUnrendered", json!({"clips": [pieces[1].0]})).unwrap();
    assert!(s.project.rendered.is_empty());
    let got: Vec<TrackItem> = s.active_sequence().unwrap().video_tracks[0].items.clone();
    for (g, w) in got.iter().zip(&want) {
        assert_eq!((g.start, g.duration, g.source_in, g.item, &g.effects), (w.start, w.duration, w.source_in, w.item, &w.effects));
    }
    assert_eq!(frames(&mut s, [0, 5, 19, 20, 30]), picture);
}

fn wait_for(s: &mut Session, id: u64) {
    let job = s.jobs.iter().find(|j| j.id == id).unwrap().clone();
    while !job.progress.finished.load(Ordering::Acquire) || job.result.lock().unwrap().is_none() {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    s.poll_persistence();
}

#[test]
fn nothing_changes_until_the_files_are_complete() {
    let (mut s, c, dir) = two_movies("render-job");
    dress(&mut s, c[0]);
    let before = s.project.clone();
    let start = |s: &mut Session| {
        let p = json!({"clips": [c[0].0, c[1].0], "folder": dir.join("out").to_string_lossy()});
        s.execute("clip.renderAndReplace", p).unwrap()["job"].as_u64().unwrap()
    };
    // cancelled: no change and no file
    let id = start(&mut s);
    assert!(s.execute("clip.renderAndReplace", json!({"clips": [c[1].0]})).is_err(), "one at a time on a sequence");
    s.execute("jobs.cancel", json!({"job": id})).unwrap();
    wait_for(&mut s, id);
    assert!(Arc::ptr_eq(&s.project, &before));
    assert_eq!(files(&dir), Vec::<String>::new());

    // edited meanwhile: that clip is left alone, a clip that only moved is replaced where it is now
    let id = start(&mut s);
    assert!(Arc::ptr_eq(&s.project, &before), "not before it is done");
    s.execute("effects.setParam", json!({"clip": c[0].0, "effect": "opacity", "param": "opacity", "value": 50.0})).unwrap();
    s.execute("timeline.move", json!({"moves": [{"clip": c[1].0, "track": "V1", "time": {"frame": 60}}]})).unwrap();
    let moved = clip(&s, c[1]);
    let picture = frames(&mut s, [60, 100]);
    wait_for(&mut s, id);
    assert_eq!(s.project.rendered.len(), 1);
    assert!(clip(&s, c[0]).effects.iter().any(|e| e.effect == "gaussian_blur"));
    assert_eq!((clip(&s, c[1]).start, clip(&s, c[1]).duration), (moved.start, moved.duration));
    assert!(worst(&picture, &frames(&mut s, [60, 100])) > 44.0);
    assert_eq!(files(&dir), ["Two Rendered.mov"], "the file of the edited clip is removed");
    s.execute("clip.restoreUnrendered", json!({"clips": [c[1].0]})).unwrap();
    assert_eq!(clip(&s, c[1]), moved);

    // a second render never writes over the first file
    render(&mut s, &[c[1]], &dir, json!({}));
    assert_eq!(files(&dir), ["Two Rendered 2.mov", "Two Rendered.mov"]);
}

#[test]
fn what_cannot_be_rendered_is_refused_with_a_reason() {
    let (mut s, c, dir) = two_movies("render-refuse");
    let run = |s: &mut Session, p: Value| s.execute("clip.renderAndReplace", p).unwrap_err().to_string();
    let before = s.project.clone();
    assert!(run(&mut s, json!({"clips": [c[0].0], "preset": "nope"})).contains("nope"));
    assert!(run(&mut s, json!({"clips": [c[0].0], "handles": -1})).contains("handles"));
    // a folder that cannot be made
    let blocked = dir.join("One.mov").join("x").to_string_lossy().into_owned();
    assert!(!run(&mut s, json!({"clips": [c[0].0], "folder": blocked})).is_empty());
    assert!(Arc::ptr_eq(&s.project, &before));
    // missing footage is never rendered as the offline slate
    let item = clip(&s, c[0]).item;
    s.execute("media.makeOffline", json!({"items": [item.0]})).unwrap();
    assert!(run(&mut s, json!({"clips": [c[0].0], "wait": true})).contains("offline"));
    // the original was deleted from the project: restoring says so and changes nothing
    render(&mut s, &[c[1]], &dir, json!({}));
    let original = s.project.rendered.values().next().unwrap().original.item;
    let mut p = (*s.project).clone();
    p.items.remove(&original);
    p.root.remove_item(original);
    s.project = Arc::new(p);
    let e = s.execute("clip.restoreUnrendered", json!({"clips": [c[1].0]})).unwrap_err().to_string();
    assert!(e.contains("no longer in the project"), "{e}");
    s.state.selection.clear();
    assert!(!s.is_enabled("clip.renderAndReplace") && !s.is_enabled("clip.restoreUnrendered"));
}

/// Pixels that are not square and an HDR sequence.
#[test]
fn other_sequence_shapes_and_hdr() {
    for (name, settings) in [("par", json!({"par": [4, 3]})), ("hdr", json!({"workingSpace": "rec2100-pq"})), ("wide", json!({"wideGamut": true}))] {
        let (mut s, c, dir) = two_movies(&format!("render-{name}"));
        if name == "par" {
            let seq: ItemId = s.state.active_sequence.unwrap();
            Arc::make_mut(&mut s.project).sequence_mut(seq).unwrap().settings.par = (4, 3);
        } else {
            s.execute("sequence.colorSettings", settings).unwrap();
        }
        s.execute("effects.apply", json!({"clips": [c[0].0], "effect": "lumetri"})).unwrap();
        // cover the frame, so the file needs no alpha
        s.execute("effects.setParam", json!({"clip": c[0].0, "effect": "motion", "param": "scale", "value": 140.0})).unwrap();
        let at = [0, 20, 47];
        let picture = frames(&mut s, at);
        render(&mut s, &[c[0]], &dir, json!({}));
        let same = worst(&picture, &frames(&mut s, at));
        eprintln!("{name}: at least {same:.1} dB");
        assert!(same > 40.0, "{name}: {same} dB");
        assert_eq!(clip(&s, c[0]).source_in, Tick::ZERO);
    }
}
