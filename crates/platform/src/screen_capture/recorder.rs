//! The recorder: takes pictures, sound and pointer readings from a [`Source`] and writes one
//! movie. No `unsafe` and no operating system here; the system's parts are behind [`Source`],
//! [`Writer`] and [`Picture`], so tests run it with made-up ones.
//!
//! [`Core`] is the state machine: it is handed what arrived and the time, and does no waiting of
//! its own. [`Handle`] runs it on a thread.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use filmcraft_engine::capture::click_track::{Builder, Reading, sidecar_path};
use filmcraft_engine::capture::geometry::{Area, PointerMap};
use filmcraft_engine::capture::{AudioKind, CapturePlan, FinishedCapture, Phase, Preview, RESERVE_BYTES, Status, plan_bytes_per_second};

use super::audio::Aligner;
use super::clock::{Pacer, RecordingClock};

pub const SECOND: i64 = 1_000_000_000;
/// The last picture is repeated once nothing newer came for this long.
const PICTURE_LATENESS: i64 = SECOND / 5;
/// Silence replaces sound that has not come after this long.
const SOUND_LATENESS: i64 = SECOND / 2;
/// A microphone that delivers nothing for this long is reported.
const SILENT: i64 = 3 * SECOND;
/// How long a source may take to deliver its first picture.
const FIRST_PICTURE: i64 = 10 * SECOND;
/// Mouse presses this shortly before Pause or Stop are the ones on those buttons.
const OWN_CLICK: i64 = SECOND / 2;
/// The pointer track is saved this often while recording, so a crash loses little of it.
const TRACK_SAVE: i64 = 10 * SECOND;
/// Pictures waiting for the writer; more than this and new ones are dropped.
const MAX_PICTURES: usize = 4;
/// Sound buffers waiting (about ten seconds).
const MAX_SOUND: usize = 2_000;

pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A captured picture: cheap to clone (a reference to the system's buffer).
pub trait Picture: Clone + Send + 'static {
    /// A small copy for the panel, at most `max` pixels wide.
    fn thumbnail(&self, max: usize) -> Option<(usize, usize, Vec<u8>)>;
}

/// The movie file being written.
pub trait Writer: Send {
    type Picture: Picture;
    /// Add `picture` at grid position `slot`. `Ok(false)`: the encoder could not take it in time.
    fn picture(&mut self, slot: i64, picture: &Self::Picture) -> Result<bool, String>;
    /// Append interleaved samples to audio track `track`, starting at sample `start`.
    fn sound(&mut self, track: usize, start: i64, samples: &[f32]) -> Result<(), String>;
    /// Complete the file with `slots` pictures. Afterwards it is an ordinary movie.
    fn finish(&mut self, slots: i64) -> Result<(), String>;
}

/// The pointer as the system reports it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PointerReading {
    /// Global screen points.
    pub x: f64,
    pub y: f64,
    pub left: bool,
    pub right: bool,
    pub left_presses: u32,
    pub right_presses: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    Pause,
    Resume,
    /// End; keep what was recorded?
    Stop(bool),
}

/// Something that happened at a time of the source's clock.
pub enum Event<P> {
    Picture {
        picture: P,
        /// Where the source is on screen now, for a window that moves.
        screen: Option<Area>,
    },
    Sound {
        kind: AudioKind,
        rate: u32,
        channels: usize,
        samples: Vec<f32>,
    },
    Pointer(PointerReading),
    /// Something to tell the user while recording goes on.
    Warning(String),
    /// The source is gone: finish with what there is.
    Ended(String),
    Control(Control),
    /// Time passed (sources with a clock of their own).
    Tick,
}

struct Entry<P> {
    /// When it was captured, on the source's clock.
    at: i64,
    /// The time to process it at: the source's clock when it was delivered.
    now: i64,
    event: Event<P>,
}

struct Queue<P> {
    entries: VecDeque<Entry<P>>,
    pictures: usize,
    sound: usize,
    dropped: u64,
    closed: bool,
}

/// Where a source delivers to. Cloned into its callbacks; never blocks them.
pub struct Inbox<P>(Arc<(Mutex<Queue<P>>, Condvar)>);

impl<P> Clone for Inbox<P> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<P> Default for Inbox<P> {
    fn default() -> Self {
        let q = Queue { entries: VecDeque::new(), pictures: 0, sound: 0, dropped: 0, closed: false };
        Self(Arc::new((Mutex::new(q), Condvar::new())))
    }
}

impl<P> Inbox<P> {
    /// Deliver `event`, captured at `at`, at time `now`. When the recorder has fallen behind,
    /// pictures are dropped (and counted) and sound, after ten seconds, too.
    pub fn deliver(&self, at: i64, now: i64, event: Event<P>) {
        let (q, wake) = &*self.0;
        let mut q = lock(q);
        if q.closed {
            return;
        }
        match &event {
            Event::Picture { .. } if q.pictures >= MAX_PICTURES => {
                q.dropped += 1;
                return;
            }
            Event::Picture { .. } => q.pictures += 1,
            Event::Sound { .. } if q.sound >= MAX_SOUND => return,
            Event::Sound { .. } => q.sound += 1,
            _ => {}
        }
        q.entries.push_back(Entry { at, now, event });
        wake.notify_all();
    }

    /// Wait until there is room for another picture (sources that can wait, unlike a screen).
    pub fn wait_for_room(&self) {
        let (q, wake) = &*self.0;
        let mut q = lock(q);
        while !q.closed && (q.pictures >= MAX_PICTURES || q.sound >= 64) {
            q = wake.wait_timeout(q, Duration::from_millis(100)).map_or_else(|e| e.into_inner().0, |r| r.0);
        }
    }

    pub fn is_closed(&self) -> bool {
        lock(&self.0.0).closed
    }

    fn take(&self, wait: Duration) -> Option<Entry<P>> {
        let (q, wake) = &*self.0;
        let mut q = lock(q);
        if q.entries.is_empty() {
            q = wake.wait_timeout(q, wait).map_or_else(|e| e.into_inner().0, |r| r.0);
        }
        let e = q.entries.pop_front()?;
        match &e.event {
            Event::Picture { .. } => q.pictures = q.pictures.saturating_sub(1),
            Event::Sound { .. } => q.sound = q.sound.saturating_sub(1),
            _ => {}
        }
        wake.notify_all();
        Some(e)
    }

    /// Forget the pictures, sound and readings that are waiting: they are older than what follows.
    fn flush(&self) {
        let mut q = lock(&self.0.0);
        q.entries.retain(|e| matches!(e.event, Event::Control(_) | Event::Ended(_) | Event::Warning(_)));
        (q.pictures, q.sound, q.dropped) = (0, 0, 0);
    }

    fn take_dropped(&self) -> u64 {
        std::mem::take(&mut lock(&self.0.0).dropped)
    }

    fn close(&self) {
        let (q, wake) = &*self.0;
        let mut q = lock(q);
        q.closed = true;
        q.entries.clear();
        wake.notify_all();
    }
}

/// An open source. Dropping it stops it; nothing is delivered afterwards.
pub trait Source {
    /// The source's clock (nanoseconds).
    fn now(&self) -> i64;
    /// Deliver pointer readings from now on, or stop. Called only while a recording that saves a
    /// pointer track runs.
    fn set_pointer(&mut self, on: bool);
    /// Whether the clock runs by itself. A made-up source that runs as fast as it can says no, and
    /// time then only passes with what it delivers.
    fn real_time(&self) -> bool {
        true
    }
}

/// What the recorder's thread and the user interface share.
#[derive(Default)]
pub struct Shared {
    pub status: Status,
    pub preview: Option<Arc<Preview>>,
}

/// Lets a second recording begin at the very moment the first one did, however long its device took to open.
#[derive(Clone, Default)]
pub struct Start(Arc<std::sync::atomic::AtomicI64>);

/// How a recording begins: by its countdown, by its countdown while telling others, or when another one did.
#[derive(Clone, Default)]
pub enum Begins {
    #[default]
    Alone,
    Leads(Start),
    Follows(Start),
}

pub type FreeSpace = Box<dyn Fn(&Path) -> Option<u64> + Send>;
pub type MakeWriter<W> = Box<dyn FnOnce(&CapturePlan) -> Result<W, String> + Send>;

/// The recording state machine.
pub struct Core<W: Writer> {
    plan: CapturePlan,
    begins: Begins,
    make_writer: Option<MakeWriter<W>>,
    writer: Option<W>,
    free_space: FreeSpace,
    shared: Arc<Mutex<Shared>>,

    phase: Phase,
    opened: i64,
    clock: RecordingClock,
    pacer: Pacer,
    sound: Vec<(AudioKind, Aligner)>,
    /// The newest picture: what the next grid position shows if nothing newer comes.
    latest: Option<W::Picture>,
    /// The newest picture captured during a pause. It is shown only from the moment recording goes
    /// on: what was on screen during a pause must not reach the movie.
    waiting: Option<W::Picture>,
    pointer_map: PointerMap,
    pointer: Option<Builder>,
    pointer_failed: bool,

    dropped: u64,
    warnings: Vec<String>,
    /// Stop was asked for at this time; late deliveries are still taken for a moment.
    stopping: Option<(i64, bool)>,
    /// Everything captured before the stop has had time to arrive.
    drained: bool,
    /// The movie file was opened just now, which takes a moment.
    opened_file: bool,
    ended: Option<String>,
    /// When the microphone was last heard, or could first have been.
    microphone_heard: i64,
    next_disk_check: i64,
    next_track_save: i64,
    next_thumbnail: i64,
    serial: u64,
    free: Option<u64>,
}

impl<W: Writer> Core<W> {
    pub fn new(plan: CapturePlan, make_writer: MakeWriter<W>, free_space: FreeSpace, shared: Arc<Mutex<Shared>>, now: i64) -> Self {
        let sound = plan
            .audio()
            .into_iter()
            .map(|k| match k {
                AudioKind::System => (k, Aligner::new(2, plan.system_gain_db)),
                AudioKind::Microphone => (k, Aligner::new(1, plan.microphone_gain_db)),
            })
            .collect();
        let core = Self {
            begins: Begins::Alone,
            make_writer: Some(make_writer),
            writer: None,
            free_space,
            shared,
            phase: if plan.record { Phase::Countdown } else { Phase::Previewing },
            opened: now,
            clock: RecordingClock::default(),
            pacer: Pacer::new(plan.fps),
            sound,
            latest: None,
            waiting: None,
            pointer_map: PointerMap::full(plan.screen, plan.width, plan.height),
            pointer: plan.pointer_track.then(|| Builder::new(plan.width, plan.height, plan.show_pointer)),
            pointer_failed: false,
            dropped: 0,
            warnings: Vec::new(),
            stopping: None,
            drained: false,
            opened_file: false,
            ended: None,
            microphone_heard: now,
            next_disk_check: now,
            next_track_save: now + TRACK_SAVE,
            next_thumbnail: now,
            serial: 0,
            free: None,
            plan,
        };
        core.publish(now);
        core
    }

    pub fn begins(mut self, begins: Begins) -> Self {
        self.begins = begins;
        self
    }

    #[cfg(test)]
    pub fn phase(&self) -> Phase {
        self.phase
    }
    /// Pointer readings are wanted: a recording that saves them is running.
    pub fn wants_pointer(&self) -> bool {
        self.phase == Phase::Recording && self.pointer.is_some() && self.stopping.is_none()
    }
    pub fn is_over(&self) -> bool {
        matches!(self.phase, Phase::Finished | Phase::Failed | Phase::Idle)
    }

    /// Whether the movie file was opened since the last call: what waited meanwhile is out of date.
    pub fn take_opened_file(&mut self) -> bool {
        std::mem::take(&mut self.opened_file)
    }
    /// The source can be closed; [`Core::complete`] is next.
    pub fn is_drained(&self) -> bool {
        self.drained && self.phase == Phase::Finishing
    }

    fn countdown_end(&self) -> i64 {
        self.opened + (self.plan.countdown_seconds.clamp(0.0, 60.0) * SECOND as f64) as i64
    }

    /// Take `event`, captured at `at`, at time `now`.
    pub fn handle(&mut self, at: i64, now: i64, event: Event<W::Picture>) {
        if self.is_over() {
            return;
        }
        let r = match event {
            Event::Picture { picture, screen } => self.picture(at, now, picture, screen),
            Event::Sound { kind, rate, channels, samples } => self.heard(at, kind, rate, channels, &samples),
            Event::Pointer(p) => {
                self.pointed(at, p);
                Ok(())
            }
            Event::Warning(w) => {
                self.warn(w);
                Ok(())
            }
            Event::Ended(why) => {
                self.source_ended(why, now);
                Ok(())
            }
            Event::Control(c) => self.control(c, now),
            Event::Tick => Ok(()),
        };
        let r = r.and_then(|()| self.pass(now));
        if let Err(e) = r {
            self.broken(e);
        }
        self.publish(now);
    }

    /// Time passed without a delivery.
    pub fn tick(&mut self, now: i64) {
        self.handle(now, now, Event::Tick);
    }

    /// A picture could not be taken from the source's queue in time.
    pub fn count_dropped(&mut self, n: u64) {
        if self.phase == Phase::Recording {
            self.dropped += n;
        }
    }

    fn warn(&mut self, w: String) {
        if !self.warnings.contains(&w) && self.warnings.len() < 8 {
            log::warn!("screen recording: {w}");
            self.warnings.push(w);
        }
    }

    fn picture(&mut self, at: i64, now: i64, picture: W::Picture, screen: Option<Area>) -> Result<(), String> {
        if let Some(s) = screen {
            self.pointer_map.screen = s;
        }
        if now >= self.next_thumbnail {
            // a preview is to look at; while recording it only shows that something arrives
            self.next_thumbnail = now + if self.phase == Phase::Previewing { SECOND / 12 } else { SECOND / 2 };
            if let Some((width, height, rgba)) = picture.thumbnail(480) {
                self.serial += 1;
                lock(&self.shared).preview = Some(Arc::new(Preview { serial: self.serial, width, height, rgba }));
            }
        }
        if let Some(t) = self.clock.map(at) {
            // the last picture stays up to this one's place. This one is written once its place has
            // passed: a newer one may take it, and the recording may end before it
            self.repeat_until(self.pacer.slot(t))?;
            self.latest = Some(picture);
        } else if !self.clock.started() {
            self.latest = Some(picture);
        } else if self.phase == Phase::Paused {
            self.waiting = Some(picture);
        }
        Ok(())
    }

    fn repeat_until(&mut self, slot: i64) -> Result<(), String> {
        while self.pacer.next() < slot && self.latest.is_some() {
            self.write_latest()?;
        }
        Ok(())
    }

    fn write_latest(&mut self) -> Result<(), String> {
        let (Some(w), Some(p)) = (self.writer.as_mut(), self.latest.as_ref()) else { return Ok(()) };
        if !w.picture(self.pacer.next(), p)? {
            self.dropped += 1;
        }
        self.pacer.advance();
        Ok(())
    }

    fn heard(&mut self, at: i64, kind: AudioKind, rate: u32, channels: usize, samples: &[f32]) -> Result<(), String> {
        let Some(i) = self.sound.iter().position(|(k, _)| *k == kind) else { return Ok(()) };
        if channels == 0 || rate == 0 {
            return Ok(());
        }
        if kind == AudioKind::Microphone {
            self.microphone_heard = self.microphone_heard.max(at);
        }
        let resampled;
        let samples = if rate == super::audio::RATE {
            samples
        } else {
            resampled = resample(samples, channels, rate);
            &resampled
        };
        let Some((_, aligner)) = self.sound.get_mut(i) else { return Ok(()) };
        let track_samples = aligner.convert(samples, channels);
        let ch = aligner.channels();
        let frames = (track_samples.len() / ch) as i64;
        let length = i128::from(frames) * i128::from(SECOND) / i128::from(super::audio::RATE);
        // only what was captured while recording ran, each part at its own place
        let parts: Vec<_> = self.clock.slices(at, at + length as i64).collect();
        for (from, to, place) in parts {
            let a = super::audio::samples_at(from - at).clamp(0, frames) as usize * ch;
            let b = super::audio::samples_at(to - at).clamp(0, frames) as usize * ch;
            let Some(part) = track_samples.get(a..b) else { continue };
            let out = aligner.place(place, part);
            let start = aligner.written() - (out.len() / ch) as i64;
            if let Some(w) = self.writer.as_mut()
                && !out.is_empty()
            {
                w.sound(i, start, &out)?;
            }
        }
        Ok(())
    }

    fn silence_until(&mut self, t: i64) -> Result<(), String> {
        for (i, (_, aligner)) in self.sound.iter_mut().enumerate() {
            let start = aligner.written();
            let n = aligner.fill_to(t);
            let ch = aligner.channels();
            let Some(w) = self.writer.as_mut() else { continue };
            // in pieces: a long gap (a paused writer) must not become one huge buffer
            let piece = vec![0.0f32; n.min(48_000 * ch)];
            let mut done = 0;
            while done < n {
                let len = (n - done).min(piece.len());
                w.sound(i, start + (done / ch) as i64, piece.get(..len).unwrap_or_default())?;
                done += len;
            }
        }
        Ok(())
    }

    fn pointed(&mut self, at: i64, p: PointerReading) {
        let (Some(b), Some(t)) = (self.pointer.as_mut(), self.clock.map(at)) else { return };
        let Some((x, y, inside)) = self.pointer_map.map(p.x, p.y) else { return };
        b.push(Reading { t: t / 1000, x, y, inside, left: p.left, right: p.right, left_presses: p.left_presses, right_presses: p.right_presses });
    }

    fn control(&mut self, c: Control, now: i64) -> Result<(), String> {
        match (c, self.phase) {
            (Control::Pause, Phase::Recording) if self.stopping.is_none() => {
                self.clock.pause(now);
                self.phase = Phase::Paused;
                self.forget_own_click(now);
            }
            (Control::Resume, Phase::Paused) if self.stopping.is_none() => {
                self.repeat_until(self.pacer.slot(self.clock.recorded_until(now)))?;
                if let Some(p) = self.waiting.take() {
                    self.latest = Some(p);
                }
                self.clock.resume(now);
                if let Some(b) = self.pointer.as_mut() {
                    b.interrupt();
                }
                self.phase = Phase::Recording;
            }
            (Control::Stop(keep), Phase::Recording | Phase::Paused) if self.stopping.is_none() => self.stop(keep, now),
            (Control::Stop(_), Phase::Previewing) => self.phase = Phase::Idle,
            // cancelled before anything was recorded
            (Control::Stop(_), Phase::Countdown) => {
                self.remove_files();
                self.phase = Phase::Finished;
            }
            _ => {}
        }
        Ok(())
    }

    fn forget_own_click(&mut self, now: i64) {
        let t = self.clock.recorded_until(now - OWN_CLICK) / 1000;
        if let Some(b) = self.pointer.as_mut() {
            b.drop_clicks_from(t);
            b.interrupt();
        }
    }

    fn stop(&mut self, keep: bool, now: i64) {
        if self.phase == Phase::Recording {
            self.clock.pause(now);
            self.forget_own_click(now);
        }
        self.phase = Phase::Finishing;
        self.stopping = Some((now, keep));
    }

    fn source_ended(&mut self, why: String, now: i64) {
        match self.phase {
            Phase::Recording | Phase::Paused => {
                self.ended.get_or_insert(why);
                self.stop(true, now);
            }
            Phase::Finishing => {}
            _ => self.fail(why),
        }
    }

    fn fail(&mut self, why: String) {
        log::warn!("screen recording failed: {why}");
        lock(&self.shared).status.error = Some(why);
        self.remove_files();
        self.phase = Phase::Failed;
    }

    /// Remove what this recording wrote, if it wrote anything.
    fn remove_files(&mut self) {
        let wrote = self.make_writer.is_none();
        self.writer = None;
        if wrote {
            for file in [self.plan.path.clone(), sidecar_path(&self.plan.path)] {
                let _ = std::fs::remove_file(file);
            }
        }
    }

    /// The writer reported an error. What it wrote until then is fragmented and usually plays.
    fn broken(&mut self, why: String) {
        self.writer = None;
        let path = PathBuf::from(&self.plan.path);
        if self.clock.started() && std::fs::metadata(&path).is_ok_and(|m| m.len() > 0) {
            self.ended = Some(why);
            self.done(self.pacer.next());
        } else {
            self.fail(why);
        }
    }

    /// What has to happen as time passes.
    fn pass(&mut self, now: i64) -> Result<(), String> {
        match self.phase {
            // the file is opened during the countdown: starting the encoder takes long enough to
            // lose the first pictures
            Phase::Countdown if self.latest.is_some() && self.make_writer.is_some() => self.open_file()?,
            Phase::Countdown if let Begins::Follows(start) = &self.begins => {
                let at = start.0.load(std::sync::atomic::Ordering::Acquire);
                if at > 0 && self.latest.is_some() {
                    self.begin(at)?;
                } else if at > 0 && now - at > FIRST_PICTURE {
                    return Err("the camera delivered no picture".into());
                }
            }
            Phase::Countdown if now >= self.countdown_end() => {
                if self.latest.is_some() {
                    self.begin(now)?;
                } else if now - self.countdown_end() > FIRST_PICTURE {
                    return Err("the source delivered no picture".into());
                }
            }
            Phase::Recording | Phase::Paused => {
                let shown = self.clock.recorded_until(now - PICTURE_LATENESS);
                self.repeat_until(self.pacer.slot(shown))?;
                self.silence_until(self.clock.recorded_until(now - SOUND_LATENESS))?;
                if self.plan.microphone.is_some() && now - self.microphone_heard > SILENT {
                    self.warn("the microphone delivers no sound: silence is being recorded on its track".into());
                }
                self.check_disk(now);
                self.save_track(now);
            }
            Phase::Finishing => self.drained |= self.stopping.is_none_or(|(at, _)| now - at >= PICTURE_LATENESS),
            _ => {}
        }
        Ok(())
    }

    fn open_file(&mut self) -> Result<(), String> {
        self.free = (self.free_space)(&PathBuf::from(&self.plan.path));
        if self.free.is_some_and(|f| f < RESERVE_BYTES) {
            return Err("there is too little free space on the disk".into());
        }
        let make = self.make_writer.take().ok_or("the recording was already started")?;
        self.writer = Some(make(&self.plan)?);
        self.opened_file = true;
        Ok(())
    }

    fn begin(&mut self, now: i64) -> Result<(), String> {
        if let Begins::Leads(start) = &self.begins {
            start.0.store(now, std::sync::atomic::Ordering::Release);
        }
        self.clock.resume(now);
        self.phase = Phase::Recording;
        self.next_track_save = now + TRACK_SAVE;
        self.write_latest()
    }

    fn check_disk(&mut self, now: i64) {
        if now < self.next_disk_check {
            return;
        }
        self.next_disk_check = now + SECOND;
        self.free = (self.free_space)(&PathBuf::from(&self.plan.path));
        if self.free.is_some_and(|f| f < RESERVE_BYTES) {
            self.ended.get_or_insert_with(|| "the disk is almost full".into());
            self.stop(true, now);
        }
    }

    fn save_track(&mut self, now: i64) {
        if now < self.next_track_save {
            return;
        }
        self.next_track_save = now + TRACK_SAVE;
        self.write_track(false);
    }

    fn write_track(&mut self, complete: bool) -> Option<String> {
        let path = sidecar_path(&self.plan.path);
        let json = if complete {
            let end = self.pacer.next() * 1_000_000 / i64::from(self.plan.fps.max(1));
            self.pointer.take()?.finish(end).to_json()
        } else {
            self.pointer.as_ref()?.track.to_json()
        };
        // whole or not at all: a reader never sees half a file
        let part = format!("{path}.part");
        let r = std::fs::write(&part, json).and_then(|()| std::fs::rename(&part, &path));
        if let Err(e) = r {
            let _ = std::fs::remove_file(&part);
            if !self.pointer_failed {
                self.pointer_failed = true;
                self.warn(format!("the pointer track could not be saved: {e}"));
            }
            return None;
        }
        Some(path)
    }

    /// Complete the movie. Call once [`Core::is_drained`]; the source is closed by then.
    pub fn complete(&mut self) {
        let keep = self.stopping.is_none_or(|(_, keep)| keep);
        if let Err(e) = self.finish(keep) {
            self.broken(e);
        }
        self.publish(0);
    }

    fn finish(&mut self, keep: bool) -> Result<(), String> {
        if !keep {
            self.remove_files();
            self.phase = Phase::Finished;
            return Ok(());
        }
        // both ends at the same time: the last picture lasts to the end of the last grid position
        let total = self.clock.recorded_until(i64::MAX / 2);
        let slots = self.pacer.count(total).max(self.pacer.next());
        self.repeat_until(slots)?;
        self.silence_until(slots * SECOND / i64::from(self.plan.fps.max(1)))?;
        self.publish(0);
        if let Some(mut w) = self.writer.take() {
            w.finish(slots)?;
        }
        self.done(slots);
        Ok(())
    }

    fn done(&mut self, slots: i64) {
        let pointer_track = self.write_track(true);
        let finished = FinishedCapture {
            path: self.plan.path.clone(),
            seconds: slots as f64 / f64::from(self.plan.fps.max(1)),
            frames: slots.max(0) as u64,
            dropped: self.dropped,
            bytes: std::fs::metadata(&self.plan.path).map_or(0, |m| m.len()),
            pointer_track,
            camera: None,
        };
        self.phase = Phase::Finished;
        lock(&self.shared).status.finished = Some(finished);
    }

    fn publish(&self, now: i64) {
        let mut shared = lock(&self.shared);
        let s = &mut shared.status;
        s.phase = self.phase;
        s.countdown = (self.phase == Phase::Countdown).then(|| ((self.countdown_end() - now).max(0)) as f64 / SECOND as f64);
        if self.phase == Phase::Recording {
            s.seconds = self.clock.recorded_until(now) as f64 / SECOND as f64;
        } else if self.clock.started() {
            s.seconds = self.clock.recorded_until(i64::MAX / 2) as f64 / SECOND as f64;
        }
        if self.writer.is_some() {
            s.bytes = std::fs::metadata(&self.plan.path).map_or(s.bytes, |m| m.len());
        }
        s.bytes_per_second = plan_bytes_per_second(&self.plan);
        s.free_bytes = self.free;
        s.frames = self.pacer.next().max(0) as u64;
        s.dropped = self.dropped;
        s.ended.clone_from(&self.ended);
        s.warnings.clone_from(&self.warnings);
    }

    /// Peak levels since the last call, for the meters.
    fn meter(&mut self) {
        let mut shared = lock(&self.shared);
        for (kind, a) in &mut self.sound {
            let p = a.take_peak();
            let slot = match kind {
                AudioKind::System => &mut shared.status.system_level,
                AudioKind::Microphone => &mut shared.status.microphone_level,
            };
            *slot = slot.max(p);
        }
    }
}

/// Straight-line resampling to the recorder's rate, for a device that cannot deliver it.
fn resample(samples: &[f32], channels: usize, rate: u32) -> Vec<f32> {
    let n = samples.len() / channels;
    let m = (n as u64 * u64::from(super::audio::RATE) / u64::from(rate.max(1))) as usize;
    let mut out = Vec::with_capacity(m * channels);
    for k in 0..m {
        let x = k as f64 * f64::from(rate) / f64::from(super::audio::RATE);
        let (i, u) = (x as usize, x.fract() as f32);
        for c in 0..channels {
            let at = |i: usize| samples.get(i.min(n.saturating_sub(1)) * channels + c).copied().unwrap_or(0.0);
            out.push(at(i) + (at(i + 1) - at(i)) * u);
        }
    }
    out
}

/// A recording running on its own thread.
pub struct Handle<P> {
    inbox: Inbox<P>,
    shared: Arc<Mutex<Shared>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// Opens the source on the recorder's thread (it may wait for the system there).
pub type OpenSource<P> = Box<dyn FnOnce(&CapturePlan, Inbox<P>) -> Result<Box<dyn Source>, String> + Send>;

impl<P: Picture> Handle<P> {
    pub fn start<W: Writer<Picture = P> + 'static>(
        plan: CapturePlan,
        begins: Begins,
        open: OpenSource<P>,
        make_writer: MakeWriter<W>,
        free_space: FreeSpace,
    ) -> Result<Self, String> {
        let inbox = Inbox::default();
        let shared = Arc::new(Mutex::new(Shared::default()));
        lock(&shared).status.phase = Phase::Starting;
        let (thread_inbox, thread_shared) = (inbox.clone(), shared.clone());
        let body = move || {
            let result =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run((plan, begins), open, make_writer, free_space, &thread_inbox, &thread_shared)));
            thread_inbox.close();
            let error = match result {
                Ok(Ok(())) => return,
                Ok(Err(e)) => e,
                Err(_) => "the recorder failed unexpectedly; what was recorded until then is kept on disk".into(),
            };
            let mut s = lock(&thread_shared);
            s.status.phase = Phase::Failed;
            s.status.error = Some(error);
        };
        let thread = std::thread::Builder::new().name("screen recorder".into()).spawn(body).map_err(|e| e.to_string())?;
        Ok(Self { inbox, shared, thread: Some(thread) })
    }

    pub fn control(&self, c: Control, now: i64) {
        self.inbox.deliver(now, now, Event::Control(c));
    }

    /// The state now; the meters start over.
    pub fn status(&self) -> Status {
        let mut s = lock(&self.shared);
        let out = s.status.clone();
        (s.status.system_level, s.status.microphone_level) = (0.0, 0.0);
        out
    }
    pub fn preview(&self) -> Option<Arc<Preview>> {
        lock(&self.shared).preview.clone()
    }
    pub fn is_over(&self) -> bool {
        self.thread.as_ref().is_none_or(std::thread::JoinHandle::is_finished)
    }
    /// Wait at most `limit` for the thread to end; true when it did.
    pub fn join(&mut self, limit: Duration) -> bool {
        let t0 = std::time::Instant::now();
        while !self.is_over() && t0.elapsed() < limit {
            std::thread::sleep(Duration::from_millis(5));
        }
        if self.is_over() {
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
            return true;
        }
        false
    }
}

struct CloseOnDrop<'a, P>(&'a Inbox<P>);

impl<P> Drop for CloseOnDrop<'_, P> {
    fn drop(&mut self) {
        self.0.close();
    }
}

fn run<W: Writer>(
    (plan, begins): (CapturePlan, Begins),
    open: OpenSource<W::Picture>,
    make_writer: MakeWriter<W>,
    free_space: FreeSpace,
    inbox: &Inbox<W::Picture>,
    shared: &Arc<Mutex<Shared>>,
) -> Result<(), String> {
    let mut source = open(&plan, inbox.clone())?;
    let real_time = source.real_time();
    // before the source is let go, however this ends: a source that waits for room would wait forever
    let closing = CloseOnDrop(inbox);
    let mut core = Core::new(plan, make_writer, free_space, shared.clone(), source.now()).begins(begins);
    let mut pointer = false;
    while !core.is_over() {
        match inbox.take(Duration::from_millis(40)) {
            Some(e) => core.handle(e.at, e.now, e.event),
            None if real_time => core.tick(source.now()),
            None => {}
        }
        if core.take_opened_file() && real_time {
            inbox.flush();
        }
        core.count_dropped(inbox.take_dropped());
        core.meter();
        if core.wants_pointer() != pointer {
            pointer = !pointer;
            source.set_pointer(pointer);
        }
        if core.is_drained() {
            // the screen and microphone are let go before the file is completed
            drop(closing);
            drop(source);
            core.complete();
            break;
        }
    }
    Ok(())
}
