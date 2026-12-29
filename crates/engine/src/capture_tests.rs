//! Screen recording commands against a recorder that only keeps notes: nothing is captured.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use serde_json::{Value, json};

use crate::capture::geometry::{Area, Resolution};
use crate::capture::*;
use crate::media_test_util::{make_movie, tmp_dir};
use crate::{Event, Session};

#[derive(Default)]
struct Notes {
    status: Status,
    started: Vec<CapturePlan>,
    stopped: Option<bool>,
    acknowledged: usize,
}

struct Fake {
    notes: Arc<Mutex<Notes>>,
    permissions: Permissions,
}

fn refused() -> std::result::Result<(), String> {
    Err("not in this test".into())
}

impl ScreenRecorder for Fake {
    fn capabilities(&self) -> Capabilities {
        Capabilities { screen: Ok(()), system_audio: Ok(()), microphone: Ok(()), pointer_track: Ok(()), camera: Ok(()) }
    }
    fn permissions(&self) -> Permissions {
        self.permissions
    }
    fn request_permission(&mut self, _: PermissionKind) -> std::result::Result<(), String> {
        refused()
    }
    fn refresh_sources(&mut self) -> std::result::Result<(), String> {
        refused()
    }
    fn sources(&self) -> Sources {
        let display = |id, x, scale, refresh, main| DisplayInfo { id, name: format!("D{id}"), frame: Area::new(x, 0.0, 1470.0, 956.0), scale, refresh, main };
        Sources { displays: vec![display(1, 0.0, 2.0, 60.0, true), display(2, 1470.0, 1.0, 30.0, false)], ..Default::default() }
    }
    fn microphones(&self) -> Vec<MicrophoneInfo> {
        Vec::new()
    }
    fn cameras(&self) -> Vec<CameraInfo> {
        let camera = |id: &str, width, height| CameraInfo { id: id.into(), name: id.into(), width, height };
        vec![camera("built-in", 1920, 1080), camera("phone", 1280, 720)]
    }
    fn start(&mut self, plan: CapturePlan) -> std::result::Result<(), String> {
        let mut n = self.notes.lock().unwrap();
        n.status = Status { phase: if plan.record { Phase::Recording } else { Phase::Previewing }, ..Default::default() };
        n.started.push(plan);
        Ok(())
    }
    fn pause(&mut self) -> std::result::Result<(), String> {
        self.notes.lock().unwrap().status.phase = Phase::Paused;
        Ok(())
    }
    fn resume(&mut self) -> std::result::Result<(), String> {
        self.notes.lock().unwrap().status.phase = Phase::Recording;
        Ok(())
    }
    fn stop(&mut self, keep: bool) -> std::result::Result<(), String> {
        self.notes.lock().unwrap().stopped = Some(keep);
        Ok(())
    }
    fn status(&mut self) -> Status {
        self.notes.lock().unwrap().status.clone()
    }
    fn preview(&self) -> Option<Arc<Preview>> {
        None
    }
    fn acknowledge(&mut self) {
        let mut n = self.notes.lock().unwrap();
        n.acknowledged += 1;
        n.status = Status::default();
    }
    fn shut_down(&mut self, _: Duration) -> bool {
        true
    }
}

fn session(permissions: Permissions) -> (Session, Arc<Mutex<Notes>>) {
    let notes = Arc::new(Mutex::new(Notes::default()));
    let mut s = Session::default();
    s.capture.recorder = Some(Box::new(Fake { notes: notes.clone(), permissions }));
    (s, notes)
}

const ALLOWED: Permissions = Permissions { screen: Permission::Granted, microphone: Permission::Granted, camera: Permission::Granted };

/// Say the recording `path` is complete.
fn finish(notes: &Mutex<Notes>, path: &str, ended: Option<&str>) {
    let finished = FinishedCapture { path: path.into(), seconds: 1.0, frames: 30, dropped: 2, bytes: 1, pointer_track: None, camera: None };
    notes.lock().unwrap().status = Status { phase: Phase::Finished, finished: Some(finished), ended: ended.map(Into::into), ..Default::default() };
}

fn toasts(s: &mut Session) -> Vec<(String, bool)> {
    s.drain_events().into_iter().filter_map(|e| if let Event::Toast { message, error } = e { Some((message, error)) } else { None }).collect()
}

#[test]
fn a_session_without_a_window_cannot_record_and_says_why() {
    let mut s = Session::default();
    let v = s.execute("capture.status", json!({})).unwrap();
    assert_eq!(v["capabilities"]["screen"]["available"], json!(false));
    assert!(v["capabilities"]["screen"]["reason"].as_str().unwrap().contains("window"));
    for id in ["capture.start", "capture.preview", "capture.requestPermission", "capture.refreshSources", "capture.stop", "capture.pause"] {
        assert!(s.execute(id, json!({})).is_err(), "{id}");
    }
}

#[test]
fn settings_are_checked_and_kept() {
    let mut s = Session::default();
    let v = s.execute("capture.settings", json!({"fps": 60, "resolution": "1080p", "microphoneGainDb": 99, "name": " Demo "})).unwrap();
    let c = &s.prefs.capture;
    assert_eq!((c.fps, c.resolution, c.microphone_gain_db, c.name.as_str()), (60, Resolution::P1080, 30.0, "Demo"));
    assert_eq!(v["settings"]["resolution"], json!("1080p"));
    for bad in [
        json!({"fps": 24}),
        json!({"resolution": "8k"}),
        json!({"quality": 3, "name": "a/b"}),
        json!({"name": ""}),
        json!({"name": "../x"}),
        json!({"target": {"kind": "moon"}}),
    ] {
        assert!(s.execute("capture.settings", bad.clone()).is_err(), "{bad}");
    }
    assert_eq!(s.prefs.capture.name, "Demo", "a refused change changes nothing");
    let d = CapturePrefs::default();
    assert!(!d.pointer_track && !d.microphone && !d.system_audio, "nothing beyond the picture is recorded until asked for");
}

#[test]
fn a_recording_is_imported_and_placed_in_one_undo_step() {
    let dir = tmp_dir("capture_import");
    let (mut s, notes) = session(ALLOWED);
    s.execute("capture.settings", json!({"systemAudio": true, "microphone": true, "pointerTrack": true})).unwrap();
    assert!(s.execute("capture.start", json!({"dir": dir.to_str()})).is_err(), "nothing chosen");
    let v = s.execute("capture.start", json!({"dir": dir.to_str(), "target": {"kind": "display", "id": 1}})).unwrap();
    let path = v["path"].as_str().unwrap().to_string();
    assert!(path.ends_with("Screen Recording 1.mov"));
    let marker = format!("{path}.recording");
    assert!(Path::new(&marker).exists());
    {
        let n = notes.lock().unwrap();
        let p = &n.started[0];
        assert_eq!((p.width, p.height, p.fps, p.countdown_seconds), (2940, 1912, 30, 3.0));
        assert_eq!(p.audio(), vec![AudioKind::System, AudioKind::Microphone]);
        assert!(p.pointer_track && p.exclude_app);
    }
    assert!(s.execute("capture.start", json!({})).unwrap_err().to_string().contains("in progress"));
    s.execute("capture.pause", json!({})).unwrap();
    s.execute("capture.togglePause", json!({})).unwrap();
    assert_eq!(notes.lock().unwrap().status.phase, Phase::Recording);
    s.execute("capture.togglePause", json!({})).unwrap();
    assert_eq!(notes.lock().unwrap().status.phase, Phase::Paused);
    s.execute("capture.resume", json!({})).unwrap();
    make_movie(Path::new(&path), filmcraft_media::generators::DemoScene::Dunes, 64, 36, 30);
    let (items, undo) = (s.project.items.len(), s.history.undo.len());
    s.execute("capture.toggle", json!({})).unwrap();
    assert_eq!(notes.lock().unwrap().stopped, Some(true));
    finish(&notes, &path, None);
    assert!(poll(&mut s));
    assert!(!poll(&mut s), "taken once");
    assert_eq!(notes.lock().unwrap().acknowledged, 1);
    let last = s.capture.last.clone().unwrap();
    assert_eq!((last.error, last.dropped), (None, 2));
    assert!(last.item.is_some() && last.clip.is_some());
    assert!(!Path::new(&marker).exists());
    assert_eq!(s.history.undo.len(), undo + 1);
    assert!(toasts(&mut s).iter().any(|t| t.0.contains("Screen Recording 1.mov") && !t.1));
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.project.items.len(), items);
    // the next one gets the next name, though the first is no longer in the project
    let v = s.execute("capture.start", json!({"dir": dir.to_str()})).unwrap();
    assert!(v["path"].as_str().unwrap().ends_with("Screen Recording 2.mov"));
}

#[test]
fn a_recording_that_ended_by_itself_says_why_and_a_failed_one_leaves_nothing() {
    let dir = tmp_dir("capture_ended");
    let (mut s, notes) = session(ALLOWED);
    s.execute("capture.settings", json!({"addToTimeline": false, "target": {"kind": "display", "id": 1}})).unwrap();
    let path = s.execute("capture.start", json!({"dir": dir.to_str()})).unwrap()["path"].as_str().unwrap().to_string();
    make_movie(Path::new(&path), filmcraft_media::generators::DemoScene::Dunes, 64, 36, 10);
    finish(&notes, &path, Some("the disk is almost full"));
    assert!(poll(&mut s));
    let last = s.capture.last.clone().unwrap();
    assert!(last.item.is_some() && last.clip.is_none(), "imported, not placed");
    assert!(toasts(&mut s).iter().any(|t| t.0.contains("almost full") && t.1));

    let path = s.execute("capture.start", json!({"dir": dir.to_str()})).unwrap()["path"].as_str().unwrap().to_string();
    let items = s.project.items.len();
    notes.lock().unwrap().status = Status { phase: Phase::Failed, error: Some("the window is gone".into()), ..Default::default() };
    assert!(poll(&mut s));
    assert!(s.capture.last.clone().unwrap().error.unwrap().contains("the window is gone"));
    assert!(s.project.items.len() == items && !Path::new(&format!("{path}.recording")).exists());

    // discarded: nothing to import, nothing to report
    s.execute("capture.start", json!({"dir": dir.to_str()})).unwrap();
    s.execute("capture.stop", json!({"discard": true})).unwrap();
    assert_eq!(notes.lock().unwrap().stopped, Some(false));
    notes.lock().unwrap().status.phase = Phase::Finished;
    toasts(&mut s);
    assert!(poll(&mut s));
    assert!(s.project.items.len() == items && toasts(&mut s).is_empty());
}

#[test]
fn without_permission_nothing_starts_and_the_recorder_stays_idle() {
    let dir = tmp_dir("capture_denied");
    let target = json!({"dir": dir.to_str(), "target": {"kind": "display", "id": 1}});
    for screen in [Permission::NotAsked, Permission::Denied] {
        let (mut s, notes) = session(Permissions { screen, ..ALLOWED });
        assert!(s.execute("capture.start", target.clone()).unwrap_err().to_string().contains("not allowed"));
        assert!(s.execute("capture.preview", target.clone()).is_err());
        assert!(notes.lock().unwrap().started.is_empty());
    }
    let (mut s, notes) = session(Permissions { microphone: Permission::Denied, ..ALLOWED });
    s.execute("capture.settings", json!({"microphone": true})).unwrap();
    assert!(s.execute("capture.start", target.clone()).unwrap_err().to_string().contains("microphone"));
    // the one-key command opens the panel instead of failing
    let v = s.execute("capture.toggle", json!({})).unwrap();
    assert!(v["started"] == json!(false) && v["reason"].as_str().unwrap().contains("microphone") && s.capture.show_panel, "{v}");
    assert!(notes.lock().unwrap().started.is_empty());
    // a preview goes on without it
    s.execute("capture.preview", target).unwrap();
    assert_eq!(notes.lock().unwrap().started[0].microphone, None);
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "no marker is left");
}

#[test]
fn a_choice_the_source_does_not_have_is_refused_with_the_reason() {
    let (mut s, _) = session(ALLOWED);
    s.execute("capture.settings", json!({"fps": 60, "target": {"kind": "display", "id": 2}})).unwrap();
    let e = s.execute("capture.start", json!({"dir": "/nonexistent"})).unwrap_err().to_string();
    assert!(e.contains("60 fps") && e.contains("30 times"), "{e}");
    let v = s.execute("capture.status", json!({})).unwrap();
    assert!(v["frameRates"][0]["disabled"].is_null() && v["frameRates"][1]["disabled"].is_string());
    assert!(s.execute("capture.start", json!({"target": {"kind": "window", "id": 9}})).unwrap_err().to_string().contains("no longer open"));
    // a region on the second display is in that display's points, wherever the display is
    let area = json!({"x": 100, "y": 100, "width": 5000, "height": 300});
    s.execute("capture.settings", json!({"fps": 30, "target": {"kind": "region", "display": 2, "area": area}})).unwrap();
    let sources = s.capture.recorder.as_ref().unwrap().sources();
    let (screen, scale) = target_geometry(&sources, &s.capture.target.unwrap()).unwrap();
    assert_eq!((screen, scale), (Area::new(1570.0, 100.0, 1370.0, 300.0), 1.0));
}

#[test]
fn a_recording_the_app_did_not_finish_is_offered_and_only_that() {
    let dir = tmp_dir("capture_recover");
    let (mut s, _) = session(ALLOWED);
    // the recordings folder is the project's own
    s.execute("file.saveAs", json!({"path": dir.join("p.fcproj").to_str()})).unwrap();
    let (old, new, other) = (dir.join("Cut off 1.mov"), dir.join("Running 1.mov"), dir.join("Other.mov"));
    for m in [&old, &new, &other] {
        make_movie(m, filmcraft_media::generators::DemoScene::Dunes, 64, 36, 10);
    }
    let marker = |m: &Path| std::path::PathBuf::from(format!("{}.recording", m.display()));
    std::fs::write(marker(&old), b"").unwrap();
    std::fs::write(marker(&new), b"").unwrap();
    std::fs::File::options().write(true).open(&old).unwrap().set_modified(SystemTime::now() - Duration::from_secs(60)).unwrap();
    let old = old.to_str().unwrap().to_string();
    assert_eq!(s.execute("capture.recoverable", json!({})).unwrap()["recordings"], json!([old]), "one still growing belongs to a running app");
    assert!(s.execute("capture.recover", json!({"path": other.to_str()})).is_err());
    let r: Value = s.execute("capture.recover", json!({"path": old})).unwrap();
    assert!(r["item"].is_u64());
    assert!(recoverable(&s).is_empty() && Path::new(&old).exists());
    std::fs::write(marker(Path::new(&old)), b"").unwrap();
    s.execute("capture.dismissRecovery", json!({"path": old})).unwrap();
    assert!(recoverable(&s).is_empty() && Path::new(&old).exists(), "the movie itself is never deleted");
}

/// Start with the camera on, say both movies are complete, and return the outcome with the sequence it made.
fn with_camera(shape: &str, corner: &str) -> (Session, Outcome) {
    let (mut s, notes) = session(ALLOWED);
    let dir = tmp_dir(&format!("capture-camera-{shape}-{corner}"));
    let set = json!({"target": {"kind": "display", "id": 1}, "camera": true, "cameraShape": shape, "cameraCorner": corner});
    s.execute("capture.settings", set).unwrap();
    s.execute("capture.start", json!({"dir": dir.to_str().unwrap()})).unwrap();
    let plan = notes.lock().unwrap().started[0].clone();
    let camera = plan.camera_movie().expect("the camera has a movie of its own");
    assert_eq!((camera.width, camera.height, camera.fps), (1920, 1080, 30));
    assert!(camera.microphone.is_none() && !camera.system_audio && camera.path == camera_path(&plan.path), "{camera:?}");
    make_movie(Path::new(&plan.path), filmcraft_media::generators::DemoScene::Aurora, 320, 180, 24);
    make_movie(Path::new(&camera.path), filmcraft_media::generators::DemoScene::Plasma, 160, 90, 24);
    finish(&notes, &plan.path, None);
    notes.lock().unwrap().status.finished.as_mut().unwrap().camera = Some(camera.path);
    assert!(poll(&mut s));
    let out = s.capture.last.clone().unwrap();
    (s, out)
}

#[test]
fn the_camera_goes_above_the_screen_in_its_corner_and_shape() {
    for (shape, corner, masks) in [("circle", "bottomRight", 1), ("rounded", "topLeft", 1), ("rectangle", "topRight", 0)] {
        let (s, out) = with_camera(shape, corner);
        let camera = out.camera.expect("the camera was imported");
        let q = s.active_sequence().unwrap();
        let (screen, picture) = (out.clip.unwrap(), camera.clip.expect("and placed"));
        let track = |id: u64| q.video_tracks.iter().position(|t| t.items.iter().any(|i| i.id.0 == id)).unwrap();
        assert!(track(picture) > track(screen), "{shape}: above the screen");
        let item = |id: u64| q.find_item(filmcraft_project::ClipId(id)).unwrap().1;
        assert_eq!(item(picture).start, item(screen).start, "{shape}: at the same time");
        assert_eq!(item(picture).effects.iter().map(|e| e.masks.len()).sum::<usize>(), masks, "{shape}");
        let position = s.project.sequences().count();
        assert_eq!(position, 1);
    }
}

#[test]
fn a_camera_that_cannot_be_used_is_refused_with_the_reason() {
    let (mut s, _) = session(Permissions { camera: Permission::NotAsked, ..ALLOWED });
    s.execute("capture.settings", json!({"target": {"kind": "display", "id": 1}, "camera": true})).unwrap();
    let e = s.execute("capture.start", json!({})).unwrap_err().to_string();
    assert!(e.contains("camera access is not allowed"), "{e}");
    let (mut s, _) = session(ALLOWED);
    s.execute("capture.settings", json!({"target": {"kind": "camera"}, "cameraDevice": "gone"})).unwrap();
    let e = s.execute("capture.start", json!({})).unwrap_err().to_string();
    assert!(e.contains("not connected"), "{e}");
}

#[test]
fn a_camera_alone_needs_no_screen_permission_and_records_its_own_size() {
    let (mut s, notes) = session(Permissions { screen: Permission::Denied, ..ALLOWED });
    let set = json!({"target": {"kind": "camera"}, "cameraDevice": "phone", "microphone": true, "systemAudio": true, "pointerTrack": true, "fps": 60});
    s.execute("capture.settings", set).unwrap();
    s.execute("capture.start", json!({"dir": tmp_dir("capture-camera-alone").to_str().unwrap()})).unwrap();
    let plan = notes.lock().unwrap().started[0].clone();
    assert_eq!((plan.target, plan.width, plan.height, plan.fps), (Target::Camera, 1280, 720, 30));
    assert!(plan.microphone.is_some() && !plan.system_audio && !plan.pointer_track && plan.camera_movie().is_none(), "{plan:?}");
}
