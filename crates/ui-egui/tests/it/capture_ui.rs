//! Screen Recording panel, driven like a user with the platform crate's made-up screen: no
//! permission is asked for and nothing real is recorded.
#![cfg(target_os = "macos")]

use std::time::{Duration, Instant};

use filmcraft_engine::capture;
use serde_json::json;

use crate::support::{Drive, Launch, driver};

driver!(Driver);

impl Driver {
    fn click(&mut self, id: &str) {
        self.click_settle(id, 2);
    }
}

fn open(dir: &std::path::Path) -> Driver {
    let mut d = Driver::demo();
    d.harness.state_mut().session.capture.recorder = Some(filmcraft_platform::screen_capture::synthetic_recorder(Default::default()));
    // recordings go beside the project
    d.exec("file.saveAs", json!({"path": dir.join("p.fcproj").to_str()}));
    d.exec("capture.settings", json!({"countdownSeconds": 0, "resolution": "720p", "systemAudio": true, "microphone": true}));
    d.ok("ui.menu.invoke", json!({"id": "window.panel.ScreenRecording"}));
    d.harness.run_steps(3);
    d
}

fn phase(d: &mut Driver) -> String {
    d.exec("capture.status", json!({}))["status"]["phase"].as_str().unwrap_or_default().to_string()
}

fn until(d: &mut Driver, what: &str, done: impl Fn(&mut Driver) -> bool) {
    let t0 = Instant::now();
    while !done(d) {
        assert!(t0.elapsed() < Duration::from_secs(30), "waiting for {what}: {}", d.exec("capture.status", json!({}))["status"]);
        std::thread::sleep(Duration::from_millis(30));
        d.harness.run_steps(1);
    }
}

fn seconds(d: &mut Driver) -> f64 {
    d.exec("capture.status", json!({}))["status"]["seconds"].as_f64().unwrap_or(0.0)
}

#[test]
fn a_recording_from_the_panel_shows_its_indicator_until_it_is_saved() {
    let dir = tempfile::tempdir().unwrap();
    let mut d = open(dir.path());
    for id in [
        "capture.source",
        "capture.display",
        "capture.fps",
        "capture.resolution",
        "capture.systemAudio",
        "capture.microphone",
        "capture.record",
        "capture.preview",
    ] {
        assert!(!d.ids(id).is_empty(), "{id} is on the panel: {:?}", d.ids("capture."));
    }
    assert!(d.ids("capture.hud").is_empty(), "no indicator while nothing records");
    d.click("capture.record");
    until(&mut d, "recording", |d| phase(d) == "recording" && seconds(d) > 0.5);
    d.harness.run_steps(2);
    for id in ["capture.hud", "capture.hud.pause", "capture.hud.stop", "capture.stop", "capture.discard"] {
        assert!(!d.ids(id).is_empty(), "{id}: {:?}", d.ids("capture."));
    }
    // closing the panel or leaving the editor does not take the indicator away
    d.ok("ui.menu.invoke", json!({"id": "window.panel.ScreenRecording"}));
    d.harness.run_steps(3);
    assert!(d.ids("capture.record").is_empty() && !d.ids("capture.hud").is_empty(), "{:?}", d.ids("capture."));
    d.harness.state_mut().ui.mode = filmcraft_ui_egui::state::Mode::Home;
    d.harness.run_steps(3);
    assert!(!d.ids("capture.hud.stop").is_empty(), "on the Home page too");
    d.click("capture.hud.pause");
    until(&mut d, "the pause", |d| phase(d) == "paused");
    d.harness.run_steps(2);
    assert!(!d.ids("capture.hud").is_empty(), "and during a pause");
    d.click("capture.hud.pause");
    until(&mut d, "the resume", |d| phase(d) == "recording");
    d.click("capture.hud.stop");
    until(&mut d, "the import", |d| d.harness.state().session.capture.last.is_some());
    d.harness.run_steps(3);
    assert!(d.ids("capture.hud").is_empty(), "gone once it is saved");
    let last = d.harness.state().session.capture.last.clone().unwrap();
    assert!(last.error.is_none() && last.item.is_some() && last.clip.is_some(), "{last:?}");
}

#[test]
fn a_region_is_drawn_by_dragging_and_cut_to_the_display() {
    let dir = tempfile::tempdir().unwrap();
    let mut d = open(dir.path());
    d.click("capture.source.region");
    let region = |d: &mut Driver| d.exec("capture.settings", json!({}))["target"].clone();
    let first = region(&mut d);
    assert_eq!((first["kind"].as_str(), first["area"]["width"].as_f64()), (Some("region"), Some(480.0)), "half the display to begin with");
    d.harness.run_steps(2);
    let [x, y, w, h] = d.element("capture.region").unwrap();
    let p = |fx: f32, fy: f32| json!({"x": x + w * fx, "y": y + h * fy});
    d.ok("ui.drag", json!({"from": p(0.1, 0.1), "to": p(0.6, 0.5)}));
    d.harness.run_steps(30);
    let a = region(&mut d)["area"].clone();
    let near = |k: &str, want: f64| assert!((a[k].as_f64().unwrap() - want).abs() < 25.0, "{k} of {a}, not {want}");
    near("x", 96.0);
    near("y", 54.0);
    near("width", 480.0);
    near("height", 216.0);
}

#[test]
fn suggested_zooms_are_accepted_and_rejected_in_the_panel() {
    use filmcraft_engine::capture::click_track::{Button, Click, ClickTrack, sidecar_path};
    let dir = tempfile::tempdir().unwrap();
    let mut d = open(dir.path());
    d.click("capture.record");
    until(&mut d, "six seconds", |d| seconds(d) > 6.0);
    d.exec("capture.stop", json!({"wait": 30}));
    let last = d.harness.state().session.capture.last.clone().unwrap();
    let mut t = ClickTrack::new(1280, 720);
    t.duration_us = 6_000_000;
    t.clicks = [(1.0, 200.0), (4.5, 1000.0)].map(|(at, x)| Click { t: (at * 1e6) as i64, x, y: 300.0, button: Button::Left, up: None }).to_vec();
    std::fs::write(sidecar_path(&last.path), t.to_json()).unwrap();
    d.exec("zoom.settings", json!({"hold": 0.5, "cooldown": 0.2}));
    d.exec("zoom.suggest", json!({"clip": last.clip}));
    d.harness.run_steps(3);
    let ids = d.ids("zoom.proposal.");
    let accept: Vec<String> = ids.iter().filter(|i| i.ends_with(".accept")).cloned().collect();
    assert_eq!(accept.len(), 2, "{ids:?}");
    d.exec("zoom.accept", json!({"proposal": accept[0].split('.').nth(2).unwrap().parse::<u64>().unwrap()}));
    d.exec("zoom.reject", json!({"all": true}));
    d.harness.run_steps(2);
    assert!(d.ids("zoom.proposal.").is_empty());
    let clip = filmcraft_project::ClipId(last.clip.unwrap());
    let s = &d.harness.state().session;
    let motion = s.active_sequence().unwrap().find_item(clip).unwrap().1.effect("motion").unwrap();
    assert_eq!(motion.param("scale").unwrap().keyframes.len(), 4, "the accepted one, and not the rejected one");
}

/// Counts what is asked of the system. `Ok` and lists would come from the real one.
#[derive(Default)]
struct Asked {
    allowed: bool,
    prompts: usize,
    listings: usize,
    microphones: usize,
    starts: usize,
}

struct Watching(std::sync::Arc<std::sync::Mutex<Asked>>);

impl Watching {
    fn asked(&self) -> std::sync::MutexGuard<'_, Asked> {
        self.0.lock().unwrap()
    }
}

impl capture::ScreenRecorder for Watching {
    fn capabilities(&self) -> capture::Capabilities {
        capture::Capabilities { screen: Ok(()), system_audio: Ok(()), microphone: Ok(()), pointer_track: Ok(()), camera: Ok(()) }
    }
    fn permissions(&self) -> capture::Permissions {
        let screen = if self.asked().allowed { capture::Permission::Granted } else { capture::Permission::NotAsked };
        capture::Permissions { screen, microphone: capture::Permission::NotAsked, camera: capture::Permission::NotAsked }
    }
    fn request_permission(&mut self, _: capture::PermissionKind) -> Result<(), String> {
        self.asked().prompts += 1;
        Ok(())
    }
    fn refresh_sources(&mut self) -> Result<(), String> {
        self.asked().listings += 1;
        Ok(())
    }
    fn sources(&self) -> capture::Sources {
        Default::default()
    }
    fn microphones(&self) -> Vec<capture::MicrophoneInfo> {
        self.asked().microphones += 1;
        Vec::new()
    }
    fn start(&mut self, _: capture::CapturePlan) -> Result<(), String> {
        self.asked().starts += 1;
        Ok(())
    }
    fn pause(&mut self) -> Result<(), String> {
        Ok(())
    }
    fn resume(&mut self) -> Result<(), String> {
        Ok(())
    }
    fn stop(&mut self, _: bool) -> Result<(), String> {
        Ok(())
    }
    fn status(&mut self) -> capture::Status {
        Default::default()
    }
    fn preview(&self) -> Option<std::sync::Arc<capture::Preview>> {
        None
    }
    fn acknowledge(&mut self) {}
    fn shut_down(&mut self, _: Duration) -> bool {
        true
    }
}

#[test]
fn opening_the_panel_without_permission_looks_at_nothing_and_asks_nothing() {
    let asked = std::sync::Arc::new(std::sync::Mutex::new(Asked::default()));
    let mut d = Driver::demo();
    d.harness.state_mut().session.capture.recorder = Some(Box::new(Watching(asked.clone())));
    let counts = |a: &std::sync::Mutex<Asked>| {
        let a = a.lock().unwrap();
        (a.prompts, a.listings, a.microphones, a.starts)
    };
    // by the one-key command, which has nothing to record yet
    assert!(d.ids("capture.").is_empty());
    d.exec("capture.toggle", json!({}));
    d.harness.run_steps(30);
    assert!(!d.ids("capture.allowScreen").is_empty(), "{:?}", d.ids("capture."));
    d.exec("capture.status", json!({}));
    assert_eq!(counts(&asked), (0, 0, 0, 0), "open, drawn and asked for its status");
    // nor through the commands behind the buttons that are off
    for id in ["capture.refreshSources", "capture.preview", "capture.start"] {
        let r = d.call("engine.execute", json!({"command": id, "params": {"target": {"kind": "display", "id": 1}}}));
        assert!(!r["error"].is_null(), "{id}: {r}");
    }
    assert_eq!(counts(&asked), (0, 0, 0, 0));
    // the button, and only the button, asks; once
    d.click("capture.allowScreen.ask");
    d.harness.run_steps(30);
    assert_eq!(counts(&asked), (1, 0, 0, 0));
    // allowed: now the sources are listed, once
    asked.lock().unwrap().allowed = true;
    d.harness.run_steps(120);
    assert_eq!(counts(&asked), (1, 1, 0, 0));
}

/// 1080p at 60 frames a second, by the clock, through the commands. How many pictures are dropped
/// depends on what else the machine is doing, so that is printed; the file being whole is checked.
#[test]
fn full_hd_at_60_is_recorded_by_the_clock() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = filmcraft_engine::Session::default();
    s.capture.recorder = Some(filmcraft_platform::screen_capture::synthetic_recorder(Default::default()));
    // the made-up display is 960 × 540 points at two pixels a point
    let settings =
        json!({"target": {"kind": "display", "id": 1}, "fps": 60, "resolution": "native", "systemAudio": true, "microphone": true, "countdownSeconds": 0});
    s.execute("capture.settings", settings).unwrap();
    let r = s.execute("capture.start", json!({"dir": dir.path().to_str()})).unwrap();
    assert_eq!((r["width"].as_u64(), r["height"].as_u64(), r["fps"].as_u64()), (Some(1920), Some(1080), Some(60)));
    let t0 = Instant::now();
    while s.execute("capture.status", json!({})).unwrap()["status"]["seconds"].as_f64().unwrap() < 10.0 {
        assert!(t0.elapsed() < Duration::from_secs(40));
        std::thread::sleep(Duration::from_millis(50));
    }
    s.execute("capture.stop", json!({"wait": 60})).unwrap();
    let last = s.capture.last.clone().unwrap();
    assert!(last.error.is_none() && last.item.is_some(), "{last:?}");
    let bytes = std::fs::metadata(&last.path).unwrap().len();
    eprintln!(
        "MEASURED live-speed 1080p60: {:.2} s, {} of {:.0} pictures dropped, {:.1} MB",
        last.seconds,
        last.dropped,
        last.seconds * 60.0,
        bytes as f64 / 1e6
    );
    let m = s.project.item(filmcraft_project::ItemId(last.item.unwrap())).unwrap().as_media().unwrap().info.clone();
    assert_eq!((m.audio_streams.len(), m.video.as_ref().map(|v| (v.width, v.height))), (2, Some((1920, 1080))));
    assert!((m.duration.seconds() - last.seconds).abs() < 0.05, "{m:?}");
}
