//! The recorder's state machine with made-up pictures and a writer that only takes notes: these
//! run on every system, without a movie file.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use filmcraft_engine::capture::click_track::ClickTrack;
use filmcraft_engine::capture::geometry::{Area, VideoCodec};
use filmcraft_engine::capture::{AudioKind, CapturePlan, Phase, RESERVE_BYTES, Status, Target};

use super::recorder::{Control, Core, Event, Handle, Inbox, Picture, PointerReading, SECOND, Shared, Source, Writer, lock};

const MS: i64 = 1_000_000;

/// A picture that is only a number.
#[derive(Clone, Debug, PartialEq)]
struct Numbered(u32);

impl Picture for Numbered {
    fn thumbnail(&self, _: usize) -> Option<(usize, usize, Vec<u8>)> {
        Some((1, 1, vec![self.0 as u8, 0, 0, 255]))
    }
}

#[derive(Default)]
struct Notes {
    /// The picture at each grid position.
    pictures: Vec<u32>,
    sound: Vec<Vec<f32>>,
    finished: Option<i64>,
    /// Refuse every picture from this grid position on.
    fail_at: Option<usize>,
    /// Grid positions the encoder is too busy for.
    busy: Vec<usize>,
}

struct Noting(Arc<Mutex<Notes>>);

impl Writer for Noting {
    type Picture = Numbered;
    fn picture(&mut self, slot: i64, picture: &Numbered) -> Result<bool, String> {
        let mut n = lock(&self.0);
        assert_eq!(slot as usize, n.pictures.len(), "grid positions come in order, without holes");
        if n.fail_at.is_some_and(|f| slot as usize >= f) {
            return Err("the disk went away".into());
        }
        n.pictures.push(picture.0);
        Ok(!n.busy.contains(&(slot as usize)))
    }
    fn sound(&mut self, track: usize, start: i64, samples: &[f32]) -> Result<(), String> {
        let mut n = lock(&self.0);
        let channels = if track == 0 && n.sound.len() == 2 { 2 } else { 1 };
        let t = n.sound.get_mut(track).ok_or("no such track")?;
        assert_eq!(start as usize * channels, t.len(), "sound is continuous");
        t.extend_from_slice(samples);
        Ok(())
    }
    fn finish(&mut self, slots: i64) -> Result<(), String> {
        lock(&self.0).finished = Some(slots);
        Ok(())
    }
}

fn plan(path: &str) -> CapturePlan {
    CapturePlan {
        record: true,
        target: Target::Display { id: 1 },
        screen: Area::new(100.0, 0.0, 960.0, 540.0),
        width: 1920,
        height: 1080,
        fps: 30,
        codec: VideoCodec::H264,
        bitrate: 1_000_000,
        show_pointer: true,
        exclude_app: true,
        system_audio: false,
        system_gain_db: 0.0,
        microphone: None,
        microphone_gain_db: 0.0,
        countdown_seconds: 0.0,
        pointer_track: false,
        path: path.into(),
        camera: None,
    }
}

struct Rig {
    core: Core<Noting>,
    notes: Arc<Mutex<Notes>>,
    shared: Arc<Mutex<Shared>>,
    free: Arc<Mutex<Option<u64>>>,
    dir: tempfile::TempDir,
}

fn rig(change: impl FnOnce(&mut CapturePlan)) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let mut p = plan(dir.path().join("x.mov").to_str().unwrap());
    change(&mut p);
    let notes = Arc::new(Mutex::new(Notes { sound: p.audio().iter().map(|_| Vec::new()).collect(), ..Default::default() }));
    let shared = Arc::new(Mutex::new(Shared::default()));
    let free = Arc::new(Mutex::new(Some(50 << 30)));
    let (n, f) = (notes.clone(), free.clone());
    let core = Core::new(
        p,
        Box::new(move |p: &CapturePlan| {
            std::fs::write(&p.path, b"movie").map_err(|e| e.to_string())?;
            Ok(Noting(n))
        }),
        Box::new(move |_: &Path| *lock(&f)),
        shared.clone(),
        0,
    );
    Rig { core, notes, shared, free, dir }
}

impl Rig {
    /// The first picture opens the file; recording starts with the next thing that happens.
    fn first(&mut self) {
        self.picture(0, 1);
        self.tick(0);
    }
    fn picture(&mut self, at_ms: i64, n: u32) {
        let now = if at_ms == 0 { 0 } else { at_ms + 5 };
        self.core.handle(at_ms * MS, now * MS, Event::Picture { picture: Numbered(n), screen: None });
    }
    fn control(&mut self, at_ms: i64, c: Control) {
        self.core.handle(at_ms * MS, at_ms * MS, Event::Control(c));
    }
    fn tick(&mut self, at_ms: i64) {
        self.core.tick(at_ms * MS);
    }
    /// Let the recorder finish after a stop at `at_ms`.
    fn drain(&mut self, at_ms: i64) {
        self.tick(at_ms + 250);
        assert!(self.core.is_drained(), "{:?}", self.core.phase());
        self.core.complete();
    }
    fn status(&self) -> Status {
        lock(&self.shared).status.clone()
    }
    fn pictures(&self) -> Vec<u32> {
        lock(&self.notes).pictures.clone()
    }
}

#[test]
fn a_still_screen_still_records_every_grid_position() {
    let mut r = rig(|_| {});
    r.first();
    assert_eq!(r.core.phase(), Phase::Recording);
    // nothing changes for two seconds; time only passes
    for t in (0..2000).step_by(40) {
        r.tick(t);
    }
    r.picture(2000, 2);
    r.control(3005, Control::Stop(true));
    r.drain(3005);
    let p = r.pictures();
    assert_eq!(p.len(), 90);
    assert_eq!((p[59], p[61]), (1, 2));
    let s = r.status();
    assert_eq!((s.phase, s.dropped), (Phase::Finished, 0));
    let f = s.finished.unwrap();
    assert_eq!((f.frames, f.seconds), (90, 3.0));
    assert_eq!(lock(&r.notes).finished, Some(90));
}

#[test]
fn the_countdown_records_nothing_and_can_be_cancelled() {
    let mut r = rig(|p| p.countdown_seconds = 3.0);
    r.first();
    r.picture(2900, 7);
    assert_eq!(r.core.phase(), Phase::Countdown);
    assert!((r.status().countdown.unwrap() - 0.095).abs() < 0.001);
    assert!(r.pictures().is_empty());
    r.tick(3000);
    assert_eq!(r.core.phase(), Phase::Recording);
    assert_eq!(r.pictures(), vec![7], "it starts with what is on screen when it starts");

    let mut r = rig(|p| p.countdown_seconds = 3.0);
    r.first();
    r.control(1000, Control::Stop(true));
    let s = r.status();
    assert!(s.phase == Phase::Finished && s.finished.is_none() && s.error.is_none());
    assert!(!r.dir.path().join("x.mov").exists());
}

#[test]
fn a_pause_is_cut_out_and_what_was_on_screen_meanwhile_never_shows() {
    let mut r = rig(|_| {});
    r.first();
    r.picture(500, 2);
    r.control(1000, Control::Pause);
    // captured before the pause, delivered after it: still part of the recording
    r.core.handle(980 * MS, 1010 * MS, Event::Picture { picture: Numbered(3), screen: None });
    r.picture(1500, 66); // something private
    r.tick(3000);
    assert_eq!(r.core.phase(), Phase::Paused);
    assert!((r.status().seconds - 1.0).abs() < 1e-9);
    r.picture(3500, 4);
    r.control(4000, Control::Resume);
    r.control(5000, Control::Stop(true));
    r.drain(5000);
    let p = r.pictures();
    assert_eq!(p.len(), 60, "one second before the pause and one after it");
    assert!(!p.contains(&66), "{p:?}");
    assert_eq!((p[28], p[29], p[30]), (2, 3, 4));
}

#[test]
fn two_sounds_keep_their_place_through_a_pause_and_a_device_that_stops() {
    let mut r = rig(|p| {
        p.system_audio = true;
        p.microphone = Some(String::new());
    });
    r.first();
    let chunk = |r: &mut Rig, at_ms: i64, kind, v: f32| {
        let channels = if kind == AudioKind::System { 2 } else { 1 };
        let event = Event::Sound { kind, rate: 48_000, channels, samples: vec![v; 480 * channels] };
        r.core.handle(at_ms * MS, (at_ms + 12) * MS, event);
    };
    for t in (0..3000).step_by(10) {
        if t == 1000 {
            r.control(1000, Control::Pause);
        }
        if t == 2000 {
            r.control(2000, Control::Resume);
        }
        let paused = (1000..2000).contains(&t);
        chunk(&mut r, t, AudioKind::System, if paused { 0.9 } else { 0.25 });
        // the microphone is unplugged half a second before the end
        if t < 2500 {
            chunk(&mut r, t, AudioKind::Microphone, if paused { 0.9 } else { 0.5 });
        }
    }
    r.control(3000, Control::Stop(true));
    r.drain(3000);
    let n = lock(&r.notes);
    assert_eq!((n.sound[0].len(), n.sound[1].len()), (96_000 * 2, 96_000), "both as long as the picture");
    assert!(n.sound[0].iter().chain(&n.sound[1]).all(|v| *v < 0.6), "nothing heard during the pause is kept");
    assert!(n.sound[0][500..].iter().all(|v| *v == 0.25), "no gap at the pause");
    assert!(n.sound[1][300..71_900].iter().all(|v| *v == 0.5));
    assert!(n.sound[1][72_100..].iter().all(|v| *v == 0.0), "silence after the device stopped");
}

#[test]
fn a_device_that_goes_silent_is_reported_while_recording() {
    let mut r = rig(|p| p.microphone = Some(String::new()));
    r.first();
    for t in (0..6000).step_by(40) {
        r.tick(t);
    }
    assert!(r.status().warnings.iter().any(|w| w.contains("microphone")), "{:?}", r.status().warnings);
    assert_eq!(r.core.phase(), Phase::Recording);
}

#[test]
fn a_lost_source_and_a_full_disk_end_with_a_finished_movie() {
    let mut r = rig(|_| {});
    r.first();
    r.tick(1000);
    r.core.handle(1500 * MS, 1500 * MS, Event::Ended("the recorded window or display is gone".into()));
    r.drain(1500);
    let s = r.status();
    assert_eq!(s.ended.as_deref(), Some("the recorded window or display is gone"));
    assert_eq!(s.finished.unwrap().frames, 45);

    let mut r = rig(|_| {});
    r.first();
    r.tick(1000);
    *lock(&r.free) = Some(RESERVE_BYTES - 1);
    r.tick(2100);
    assert_eq!(r.core.phase(), Phase::Finishing);
    r.drain(2100);
    assert!(r.status().ended.unwrap().contains("almost full"));
    assert!(r.status().finished.is_some());
}

#[test]
fn a_full_disk_or_a_source_that_never_comes_refuses_to_start() {
    let mut r = rig(|_| {});
    *lock(&r.free) = Some(1000);
    r.first();
    assert_eq!(r.core.phase(), Phase::Failed);
    assert!(r.status().error.unwrap().contains("too little free space"));
    let mut r = rig(|_| {});
    r.tick(9_000);
    assert_eq!(r.core.phase(), Phase::Countdown);
    r.tick(10_500);
    assert!(r.status().error.unwrap().contains("no picture"));
    // lost before anything was recorded: nothing to keep
    let mut r = rig(|p| p.countdown_seconds = 5.0);
    r.core.handle(0, 0, Event::Ended("gone".into()));
    assert_eq!((r.core.phase(), r.status().error.as_deref()), (Phase::Failed, Some("gone")));
}

#[test]
fn a_writer_that_fails_keeps_what_it_wrote() {
    let mut r = rig(|_| {});
    lock(&r.notes).fail_at = Some(40);
    r.first();
    for t in (0..3000).step_by(40) {
        r.tick(t);
    }
    let s = r.status();
    assert_eq!(s.phase, Phase::Finished);
    assert!(s.ended.unwrap().contains("disk went away"));
    assert_eq!(s.finished.unwrap().frames, 40);
}

#[test]
fn pictures_the_encoder_or_the_queue_could_not_take_are_counted() {
    let mut r = rig(|_| {});
    lock(&r.notes).busy = vec![3, 4];
    r.first();
    r.tick(1000);
    r.core.count_dropped(2);
    r.tick(1040);
    assert_eq!(r.status().dropped, 4);

    let inbox = Inbox::<Numbered>::default();
    for i in 0..10 {
        inbox.deliver(0, 0, Event::Picture { picture: Numbered(i), screen: None });
    }
    // a real source never waits; this only shows the queue is bounded
    inbox.deliver(0, 0, Event::Control(Control::Pause));
}

#[test]
fn a_discarded_recording_leaves_no_file() {
    let mut r = rig(|p| p.pointer_track = true);
    r.first();
    for t in (0..11_000).step_by(40) {
        r.tick(t);
    }
    assert!(r.dir.path().join("x.pointer.json").exists(), "saved while recording, for a crash");
    r.control(11_000, Control::Stop(false));
    r.drain(11_000);
    assert_eq!(std::fs::read_dir(r.dir.path()).unwrap().count(), 0);
    let s = r.status();
    assert!(s.phase == Phase::Finished && s.finished.is_none());
}

#[test]
fn clicks_are_kept_in_recording_time_and_pixels_only_while_recording() {
    let mut r = rig(|p| p.pointer_track = true);
    assert!(!r.core.wants_pointer(), "not before recording starts");
    r.first();
    assert!(r.core.wants_pointer());
    let read = |x: f64, y: f64, left: bool, presses: u32| Event::Pointer(PointerReading { x, y, left, right: false, left_presses: presses, right_presses: 0 });
    let mut presses = 5;
    let mut click = |r: &mut Rig, at_ms: i64, x: f64, y: f64| {
        r.core.handle((at_ms - 8) * MS, (at_ms - 8) * MS, read(x, y, false, presses));
        presses += 1;
        r.core.handle(at_ms * MS, at_ms * MS, read(x, y, true, presses));
        r.core.handle((at_ms + 80) * MS, (at_ms + 80) * MS, read(x, y, false, presses));
    };
    click(&mut r, 500, 580.0, 270.0); // the middle of a source that starts at x = 100
    click(&mut r, 900, 50.0, 270.0); // left of it
    click(&mut r, 1950, 200.0, 100.0); // on the Pause button
    r.control(2000, Control::Pause);
    assert!(!r.core.wants_pointer(), "not during a pause");
    click(&mut r, 2500, 300.0, 100.0);
    r.control(4000, Control::Resume);
    click(&mut r, 5000, 340.0, 135.0);
    click(&mut r, 5900, 200.0, 100.0); // on the Stop button
    r.control(6000, Control::Stop(true));
    r.drain(6000);
    let path = r.status().finished.unwrap().pointer_track.unwrap();
    let t = ClickTrack::parse(&std::fs::read(path).unwrap()).unwrap();
    assert!(t.complete && t.pointer_in_picture);
    assert_eq!((t.width, t.height, t.duration_us), (1920, 1080, 4_000_000));
    let c: Vec<_> = t.clicks.iter().map(|c| (c.t, c.x, c.y)).collect();
    assert_eq!(c, vec![(500_000, 960.0, 540.0), (3_000_000, 480.0, 270.0)]);
}

#[test]
fn a_window_that_moves_takes_its_clicks_along() {
    let mut r = rig(|p| p.pointer_track = true);
    r.first();
    let moved = Area::new(500.0, 300.0, 960.0, 540.0);
    r.core.handle(400 * MS, 405 * MS, Event::Picture { picture: Numbered(2), screen: Some(moved) });
    for (i, left) in [false, true, false].into_iter().enumerate() {
        let at = (500 + i as i64 * 8) * MS;
        r.core.handle(at, at, Event::Pointer(PointerReading { x: 980.0, y: 570.0, left, right: false, left_presses: 0, right_presses: 0 }));
    }
    r.control(2000, Control::Stop(true));
    r.drain(2000);
    let t = ClickTrack::parse(&std::fs::read(r.status().finished.unwrap().pointer_track.unwrap()).unwrap()).unwrap();
    assert_eq!((t.clicks[0].x, t.clicks[0].y), (960.0, 540.0));
}

#[test]
fn a_preview_writes_nothing() {
    let mut r = rig(|p| p.record = false);
    r.picture(0, 9);
    r.tick(5000);
    assert_eq!(r.core.phase(), Phase::Previewing);
    assert_eq!(lock(&r.shared).preview.as_ref().unwrap().rgba[0], 9);
    r.control(6000, Control::Stop(true));
    assert_eq!(r.core.phase(), Phase::Idle);
    assert_eq!(std::fs::read_dir(r.dir.path()).unwrap().count(), 0);
}

/// A source that fails to open, or whose thread panics, ends in an error and never hangs.
#[test]
fn a_source_that_cannot_open_is_reported() {
    struct Never;
    impl Source for Never {
        fn now(&self) -> i64 {
            0
        }
        fn set_pointer(&mut self, _: bool) {}
    }
    let start = |open: super::recorder::OpenSource<Numbered>| {
        let notes = Arc::new(Mutex::new(Notes::default()));
        Handle::start(
            plan("/nonexistent/x.mov"),
            super::recorder::Begins::Alone,
            open,
            Box::new(move |_: &CapturePlan| Ok(Noting(notes))),
            Box::new(|_: &Path| None),
        )
        .unwrap()
    };
    let mut h = start(Box::new(|_, _| Err("no permission".into())));
    assert!(h.join(Duration::from_secs(5)));
    assert_eq!((h.status().phase, h.status().error.as_deref()), (Phase::Failed, Some("no permission")));
    let mut h = start(Box::new(|_, _| std::panic::resume_unwind(Box::new("boom"))));
    assert!(h.join(Duration::from_secs(5)));
    assert_eq!(h.status().phase, Phase::Failed);
    // and one that is closed before it delivers anything
    let mut h = start(Box::new(|_, _| Ok(Box::new(Never))));
    h.control(Control::Stop(true), SECOND);
    assert!(h.join(Duration::from_secs(5)));
    assert_eq!(h.status().phase, Phase::Finished);
}
