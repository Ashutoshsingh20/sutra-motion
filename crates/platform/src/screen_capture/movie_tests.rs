//! Whole recordings of the made-up screen, through the real movie writer, read back with ffprobe
//! and ffmpeg and imported by the engine. No permission is asked for and nothing real is captured.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use filmcraft_engine::Session;
use filmcraft_engine::capture::geometry::VideoCodec;
use filmcraft_engine::capture::{CapturePlan, Phase, ScreenRecorder, Status};
use serde_json::{Value, json};

use super::backend::{Recorder, System};
use super::recorder::Control;
use super::synthetic::{ALLOWED, BLOCK, Cue, Options, Synthetic, plan};

const W: usize = 320;
const H: usize = 240;

fn tool(name: &str) -> Option<PathBuf> {
    let found = ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"].iter().map(|d| Path::new(d).join(name)).find(|p| p.exists());
    if found.is_none() {
        eprintln!("no {name}: the check of the file itself is skipped");
    }
    found
}

fn run(name: &str, args: &[&str]) -> Option<Vec<u8>> {
    let out = Command::new(tool(name)?).args(args).output().unwrap();
    assert!(out.status.success(), "{name} {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    let complaints = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(complaints.trim().is_empty(), "{name}: {complaints}");
    Some(out.stdout)
}

fn wait(r: &mut dyn ScreenRecorder, limit: f64, done: impl Fn(&Status) -> bool) -> Status {
    let t0 = Instant::now();
    loop {
        let s = r.status();
        if done(&s) {
            return s;
        }
        assert!(t0.elapsed().as_secs_f64() < limit, "still {s:?}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Record `cues` as fast as the encoder takes it.
fn record(dir: &Path, options: Options, change: impl FnOnce(&mut CapturePlan)) -> (Status, String) {
    let path = dir.join("movie.mov").to_str().unwrap().to_string();
    let mut p = plan(&path, W as u32, H as u32, 30);
    change(&mut p);
    let mut r = Recorder::new(Synthetic { options: Options { real_time: false, ..options }, ..Default::default() }).patient();
    r.start(p).unwrap();
    let s = wait(&mut r, 120.0, |s| matches!(s.phase, Phase::Finished | Phase::Failed));
    assert_eq!(s.error, None);
    (s, path)
}

/// The streams ffprobe finds, with their packets counted.
fn streams(path: &str) -> Option<Vec<Value>> {
    let out = run("ffprobe", &["-v", "error", "-count_packets", "-show_streams", "-of", "json", path])?;
    let v: Value = serde_json::from_slice(&out).unwrap();
    Some(v["streams"].as_array().unwrap().clone())
}

fn seconds(stream: &Value) -> f64 {
    stream["duration"].as_str().unwrap().parse().unwrap()
}

/// The number each recorded picture carries, and whether it is a flash. Read one at a time: a long
/// recording would not fit in memory.
fn pictures(path: &str) -> Option<Vec<(u32, bool)>> {
    use std::io::Read as _;
    let args = ["-v", "error", "-i", path, "-map", "0:v:0", "-fps_mode", "passthrough", "-f", "rawvideo", "-pix_fmt", "gray", "-"];
    let mut child = Command::new(tool("ffmpeg")?).args(args).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap();
    let mut out = std::io::BufReader::new(child.stdout.take().unwrap());
    let (mut f, mut v) = (vec![0u8; W * H], Vec::new());
    while out.read_exact(&mut f).is_ok() {
        let bit = |b: usize| u32::from(f[(BLOCK / 2) * W + b * BLOCK + BLOCK / 2] > 126);
        let number = (0..16).fold(0, |n, b| n << 1 | bit(b));
        // below the number, away from the moving bar
        let line = &f[(H - 20) * W..(H - 19) * W];
        let mean = line.iter().map(|v| u32::from(*v)).sum::<u32>() / W as u32;
        v.push((number, mean > 126));
    }
    let done = child.wait_with_output().unwrap();
    assert!(done.status.success() && done.stderr.is_empty(), "ffmpeg: {}", String::from_utf8_lossy(&done.stderr));
    Some(v)
}

/// When each beep starts on audio track `track`, in seconds.
fn beeps(path: &str, track: usize) -> Option<Vec<f64>> {
    let map = format!("0:a:{track}");
    let raw = run("ffmpeg", &["-v", "error", "-i", path, "-map", &map, "-ac", "1", "-f", "f32le", "-"])?;
    let s: Vec<f32> = raw.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect();
    let mut v = Vec::new();
    let mut quiet = 48_000;
    for (i, x) in s.iter().enumerate() {
        if x.abs() > 0.05 {
            if quiet > 4_800 {
                v.push(i as f64 / 48_000.0);
            }
            quiet = 0;
        } else {
            quiet += 1;
        }
    }
    Some(v)
}

/// When each flash starts, in seconds.
fn flashes(p: &[(u32, bool)], fps: f64) -> Vec<f64> {
    (0..p.len()).filter(|&i| p[i].1 && (i == 0 || !p[i - 1].1)).map(|i| i as f64 / fps).collect()
}

/// Stop after `t` recorded seconds: recording starts with the first delivery, 10 ms in.
fn stop_at(t: f64) -> Vec<(f64, Cue)> {
    vec![(t + 0.01, Cue::Control(Control::Stop(true)))]
}

/// The largest difference between two lists of times, in milliseconds, and the one at the end.
fn apart(a: &[f64], b: &[f64]) -> (f64, f64) {
    let d: Vec<f64> = a.iter().zip(b).map(|(a, b)| (a - b) * 1000.0).collect();
    (d.iter().fold(0.0, |m: f64, v| m.max(v.abs())), d.last().copied().unwrap_or(f64::NAN))
}

#[test]
fn a_recording_holds_every_picture_and_two_sound_tracks_that_stay_in_step() {
    const SECONDS: usize = 330;
    const PICTURES: usize = SECONDS * 30;
    let dir = tempfile::tempdir().unwrap();
    // a microphone whose clock is 800 ppm fast: 264 ms over this recording if nothing were done
    let options = Options { microphone_ppm: 800.0, cues: stop_at(SECONDS as f64), ..Default::default() };
    let (s, path) = record(dir.path(), options, |_| {});
    let f = s.finished.unwrap();
    assert_eq!((f.frames, f.dropped), (PICTURES as u64, 0));
    assert!((f.seconds - SECONDS as f64).abs() < 0.001 && f.bytes > 10_000);
    let Some(st) = streams(&path) else { return };
    let brief: Vec<_> = st.iter().map(|s| (s["codec_name"].as_str().unwrap(), s["channels"].as_u64(), s["sample_rate"].as_str())).collect();
    assert_eq!(brief, vec![("h264", None, None), ("pcm_s24le", Some(2), Some("48000")), ("pcm_s24le", Some(1), Some("48000"))]);
    assert_eq!((st[0]["width"].as_u64(), st[0]["height"].as_u64()), (Some(320), Some(240)));
    assert_eq!((st[0]["nb_read_packets"].as_str(), st[0]["r_frame_rate"].as_str()), (Some(PICTURES.to_string().as_str()), Some("30/1")));
    assert_eq!((st[0]["color_space"].as_str(), st[0]["color_range"].as_str()), (Some("bt709"), Some("tv")));
    for s in &st {
        assert!((seconds(s) - SECONDS as f64).abs() < 0.001, "{s}");
    }
    let p = pictures(&path).unwrap();
    assert_eq!(p.len(), PICTURES);
    // the source made 60 a second: every other one, in order
    for (i, (n, _)) in p.iter().enumerate() {
        assert!((i64::from(*n) - 2 * i as i64).abs() <= 3, "picture {i} shows {n}");
    }
    let (flash, system, mic) = (flashes(&p, 30.0), beeps(&path, 0).unwrap(), beeps(&path, 1).unwrap());
    // recording runs from 0.01 s to 330.01 s of the source: the last 10 ms hold one more beep, but no picture
    assert_eq!((flash.len(), system.len(), mic.len()), (SECONDS, SECONDS + 1, SECONDS + 1));
    let (av, mics) = (apart(&flash, &system), apart(&system, &mic));
    eprintln!(
        "MEASURED long: {SECONDS} s, {} pictures of {PICTURES}, streams {:?} s, {} marks; picture to system sound at most {:.2} ms ({:.2} at the end); system to microphone at most {:.2} ms ({:.2} at the end)",
        p.len(),
        st.iter().map(seconds).collect::<Vec<_>>(),
        flash.len(),
        av.0,
        av.1,
        mics.0,
        mics.1
    );
    assert!(av.0 < 35.0 && mics.0 < 3.0, "{av:?} {mics:?}");
}

#[test]
fn a_pause_leaves_no_trace_but_a_cut() {
    let dir = tempfile::tempdir().unwrap();
    let cues = vec![(3.0, Cue::Control(Control::Pause)), (5.5, Cue::Control(Control::Resume)), (9.5, Cue::Control(Control::Stop(true)))];
    let (s, path) = record(dir.path(), Options { cues, ..Default::default() }, |_| {});
    assert_eq!(s.finished.unwrap().frames, 210, "3 s and 4 s");
    let Some(p) = pictures(&path) else { return };
    assert_eq!(p.len(), 210);
    let n: Vec<i64> = p.iter().map(|x| i64::from(x.0)).collect();
    assert!((n[89] - 178).abs() <= 2 && (n[91] - 332).abs() <= 3, "{:?}", &n[86..94]);
    assert!(n.iter().all(|n| *n <= 181 || *n >= 328), "nothing from the pause");
    // the source's whole seconds fall half a second later after the cut, in picture and sound alike
    let want = [0.0, 1.0, 2.0, 3.5, 4.5, 5.5, 6.5];
    let (flash, system, mic) = (flashes(&p, 30.0), beeps(&path, 0).unwrap(), beeps(&path, 1).unwrap());
    for (i, w) in want.iter().enumerate() {
        assert!((flash[i] - w).abs() < 0.035 && (system[i] - w).abs() < 0.012 && (mic[i] - w).abs() < 0.012, "{w}: {} {} {}", flash[i], system[i], mic[i]);
    }
    let st = streams(&path).unwrap();
    let (av, mics) = (apart(&flash, &system), apart(&system, &mic));
    eprintln!(
        "MEASURED pause: 9.5 s with 2.5 s paused gives {} pictures, streams {:?} s; pictures {} | {} around the cut; picture to sound at most {:.2} ms, system to microphone {:.2} ms",
        p.len(),
        st.iter().map(seconds).collect::<Vec<_>>(),
        n[89],
        n[90],
        av.0,
        mics.0
    );
    assert!(st.iter().all(|s| (seconds(s) - 7.0).abs() < 0.001));
}

#[test]
fn a_still_screen_and_a_microphone_that_stops_give_whole_tracks() {
    let dir = tempfile::tempdir().unwrap();
    let cues = vec![(2.0, Cue::MicrophoneStops), (4.0, Cue::Ended("the recorded window or display is gone"))];
    let (s, path) = record(dir.path(), Options { pictures: 0.0, cues, ..Default::default() }, |_| {});
    assert_eq!(s.ended.as_deref(), Some("the recorded window or display is gone"));
    assert_eq!(s.finished.unwrap().frames, 120);
    let Some(st) = streams(&path) else { return };
    assert!(st.iter().all(|s| (seconds(s) - 4.0).abs() < 0.02), "{st:?}");
    assert_eq!(beeps(&path, 1).unwrap().len(), 2);
    assert!(pictures(&path).unwrap().iter().all(|p| p.0 == 0));
}

#[test]
fn a_large_picture_is_recorded_as_h265_without_sound_when_none_is_asked_for() {
    let dir = tempfile::tempdir().unwrap();
    let (s, path) = record(dir.path(), Options { cues: stop_at(1.0), ..Default::default() }, |p| {
        (p.codec, p.fps, p.system_audio, p.microphone) = (VideoCodec::H265, 60, false, None);
    });
    assert_eq!(s.finished.unwrap().frames, 60);
    let Some(st) = streams(&path) else { return };
    assert_eq!((st.len(), st[0]["codec_name"].as_str(), st[0]["r_frame_rate"].as_str()), (1, Some("hevc"), Some("60/1")));
}

#[test]
fn a_discarded_recording_is_removed() {
    let dir = tempfile::tempdir().unwrap();
    let cues = vec![(1.0, Cue::Control(Control::Stop(false)))];
    let (s, _) = record(dir.path(), Options { cues, ..Default::default() }, |p| p.pointer_track = true);
    assert_eq!(s.finished, None);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

/// Not a test by itself: the process the next test kills.
#[test]
fn crash_child() {
    let Some(dir) = std::env::var_os("SCREEN_RECORDER_CRASH_DIR") else { return };
    let mut r = Recorder::new(Synthetic::default());
    r.start(plan(Path::new(&dir).join("crash.mov").to_str().unwrap(), W as u32, H as u32, 30)).unwrap();
    std::thread::sleep(Duration::from_secs(60));
}

#[test]
fn a_recording_cut_off_by_a_crash_still_plays_and_imports() {
    let dir = tempfile::tempdir().unwrap();
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "screen_capture::movie_tests::crash_child", "--test-threads=1"])
        .env("SCREEN_RECORDER_CRASH_DIR", dir.path())
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_millis(9_000));
    assert!(child.try_wait().unwrap().is_none(), "it was still recording");
    // SIGKILL: no handler, no destructor runs
    child.kill().unwrap();
    child.wait().unwrap();
    let path = dir.path().join("crash.mov").to_str().unwrap().to_string();
    if let Some(st) = streams(&path) {
        let n: u64 = st[0]["nb_read_packets"].as_str().unwrap().parse().unwrap();
        assert!(n >= 120, "{n} pictures survive of about 8 seconds");
        assert_eq!(st.len(), 3);
        let p = pictures(&path).unwrap();
        assert_eq!(p.len() as u64, n, "every one of them decodes");
        eprintln!("MEASURED crash: killed after about 9 s, {n} pictures and {:?} s of each stream survive", st.iter().map(seconds).collect::<Vec<_>>());
    }
    let mut s = Session::default();
    let r = s.execute("file.import", json!({"paths": [path]})).unwrap();
    let item = &s.project.items[&filmcraft_project::ItemId(r["items"][0].as_u64().unwrap())];
    let filmcraft_project::ItemKind::Media(m) = &item.kind else { panic!("{r}") };
    assert_eq!(m.info.audio_streams.len(), 2);
    assert!(m.info.duration.seconds() >= 4.0, "{:?}", m.info.duration);
}

/// Wait for the recorder through the commands, as the app does.
fn until(s: &mut Session, limit: f64, done: impl Fn(&Value) -> bool) -> Value {
    let t0 = Instant::now();
    loop {
        let v = s.execute("capture.status", json!({})).unwrap();
        if done(&v) {
            return v;
        }
        assert!(t0.elapsed().as_secs_f64() < limit, "still {v}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn from_the_commands_to_editable_zooms_on_the_timeline() {
    let dir = tempfile::tempdir().unwrap();
    // clicks in the middle and near a corner of the made-up 960 × 540 point display
    let cues = vec![(1.2, Cue::Click(480.0, 270.0)), (1.6, Cue::Click(500.0, 280.0)), (5.4, Cue::Click(900.0, 60.0))];
    let mut s = Session::default();
    s.capture.recorder = Some(super::synthetic_recorder(Options { cues, ..Default::default() }));
    let settings = json!({"target": {"kind": "display", "id": 1}, "resolution": "720p", "systemAudio": true, "microphone": true, "pointerTrack": true, "countdownSeconds": 0});
    s.execute("capture.settings", settings).unwrap();
    let started = s.execute("capture.start", json!({"dir": dir.path().to_str()})).unwrap();
    assert_eq!((started["width"].as_u64(), started["height"].as_u64()), (Some(1280), Some(720)));
    let movie = started["path"].as_str().unwrap().to_string();
    assert!(Path::new(&format!("{movie}.recording")).exists());
    assert!(s.execute("capture.start", json!({})).is_err(), "one at a time");
    until(&mut s, 20.0, |v| v["status"]["seconds"].as_f64().unwrap() > 3.0);
    s.execute("capture.pause", json!({})).unwrap();
    until(&mut s, 5.0, |v| v["status"]["phase"] == "paused");
    s.execute("capture.resume", json!({})).unwrap();
    let v = until(&mut s, 20.0, |v| v["status"]["seconds"].as_f64().unwrap() > 8.5);
    assert!(v["status"]["bytes"].as_u64().unwrap() > 0 && v["status"]["freeBytes"].as_u64().unwrap() > 0);
    let r = s.execute("capture.stop", json!({"wait": 30})).unwrap();
    let last = &r["last"];
    assert!(last["error"].is_null(), "{last}");
    assert_eq!(last["pointerTrack"], json!(true), "{last}");
    // by the clock, beside other tests: how many are dropped is this machine's load, not a property
    eprintln!(
        "MEASURED live-speed 720p: {} s, {} of {} pictures dropped",
        last["seconds"],
        last["dropped"],
        (last["seconds"].as_f64().unwrap() * 30.0).round()
    );
    assert!(!Path::new(&format!("{movie}.recording")).exists());

    // in the project with both sound tracks, and on the timeline
    let clip = last["clip"].as_u64().expect("placed on the timeline");
    let q = s.active_sequence().unwrap();
    assert_eq!((q.settings.width, q.settings.height), (1280, 720));
    assert_eq!(q.audio_tracks.iter().filter(|t| !t.items.is_empty()).count(), 2, "each sound on its own track");

    // zooms are proposals first, then ordinary keyframes
    let before = s.project.clone();
    let p = s.execute("zoom.suggest", json!({"clip": clip, "hold": 0.5, "cooldown": 0.2})).unwrap();
    let list = p["proposals"].as_array().unwrap();
    assert_eq!(list.len(), 2, "{p}");
    assert_eq!((list[0]["label"].as_str(), list[1]["label"].as_str()), (Some("2 clicks"), Some("1 click")));
    assert!(std::sync::Arc::ptr_eq(&before, &s.project), "suggesting changes nothing");
    s.execute("zoom.accept", json!({"proposal": list[0]["proposal"]})).unwrap();
    let item = s.active_sequence().unwrap().find_item(filmcraft_project::ClipId(clip)).unwrap().1.clone();
    let m = item.effect("motion").unwrap();
    assert_eq!((m.param("scale").unwrap().keyframes.len(), m.param("position").unwrap().keyframes.len()), (4, 4));
    s.execute("edit.undo", json!({})).unwrap();
    assert!(
        !s.active_sequence().unwrap().find_item(filmcraft_project::ClipId(clip)).unwrap().1.effect("motion").unwrap().param("scale").unwrap().is_animated()
    );
}

#[test]
fn closing_the_app_while_recording_completes_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("quit.mov").to_str().unwrap().to_string();
    let mut r = Recorder::new(Synthetic::default());
    r.start(plan(&path, W as u32, H as u32, 30)).unwrap();
    wait(&mut r, 20.0, |s| s.seconds > 1.5);
    assert!(r.shut_down(Duration::from_secs(10)));
    if let Some(st) = streams(&path) {
        assert!(seconds(&st[0]) >= 1.5);
    }
}

#[test]
fn nothing_opens_without_permission() {
    use filmcraft_engine::capture::{Permission, Permissions};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("no.mov").to_str().unwrap().to_string();
    let denied = Synthetic { permissions: Permissions { screen: Permission::Denied, ..ALLOWED }, ..Default::default() };
    assert!(denied.sources().displays.is_empty());
    let mut r = Recorder::new(denied);
    assert!(r.start(plan(&path, 320, 240, 30)).is_err());
    let mute = Synthetic { permissions: Permissions { microphone: Permission::Denied, ..ALLOWED }, ..Default::default() };
    assert!(Recorder::new(mute).start(plan(&path, 320, 240, 30)).unwrap_err().contains("microphone"));
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

/// The camera's movie is as long as the screen's and shows the same moments, although the camera opened later.
#[test]
fn a_camera_recorded_beside_the_screen_stays_in_step_with_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Screen 1.mov");
    let options = Options { camera_delay: 0.4, ..Default::default() };
    let mut r = Recorder::new(Synthetic { options, ..Default::default() });
    let mut wanted = plan(path.to_str().unwrap(), 640, 360, 30);
    wanted.camera = Some(filmcraft_engine::capture::CameraInfo { id: "test-camera".into(), name: "Test".into(), width: 640, height: 360 });
    r.start(wanted).unwrap();
    std::thread::sleep(Duration::from_millis(1500));
    r.pause().unwrap();
    std::thread::sleep(Duration::from_millis(400));
    r.resume().unwrap();
    std::thread::sleep(Duration::from_millis(900));
    r.stop(true).unwrap();
    let t0 = std::time::Instant::now();
    let status = loop {
        let s = r.status();
        if matches!(s.phase, Phase::Finished | Phase::Failed) || t0.elapsed() > Duration::from_secs(20) {
            break s;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let finished = status.finished.expect("the recording finished");
    let camera = finished.camera.expect("with the camera's movie");
    assert_eq!(camera, filmcraft_engine::capture::camera_path(&finished.path));
    let frames = |p: &str| {
        let out = std::process::Command::new("ffprobe")
            .args(["-v", "error", "-count_packets", "-select_streams", "v:0", "-show_entries", "stream=nb_read_packets", "-of", "csv=p=0", p])
            .output();
        out.ok().and_then(|o| String::from_utf8_lossy(&o.stdout).trim().trim_end_matches(',').parse::<i64>().ok())
    };
    if let (Some(a), Some(b)) = (frames(&finished.path), frames(&camera)) {
        assert!((a - b).abs() <= 1, "{a} and {b} frames");
        assert!(a > 60, "{a} frames of about 72");
    }
}
