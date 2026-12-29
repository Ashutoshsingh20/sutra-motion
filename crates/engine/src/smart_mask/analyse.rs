//! Cutting a subject out of a stretch of a clip: the background job.
//!
//! Pictures are read in order on one thread and handed to a few workers, each of which finds the
//! things in its picture and waits to be told which of them the subject is. That is decided here,
//! in order ([`Follower`]); the worker then cuts the matte and packs it, and it is written away.
//!
//! What has to be done comes from what is there already ([`Store::missing`]), so a stopped or
//! failed analysis and a clip that was made longer go on from the last picture they have.
//!
//! Pictures in which nothing was found are written only once the subject was found in some picture
//! of the clip ([`Held`]). If it never is, the analysis fails and leaves nothing behind, so the mask
//! stays "needs analysis" and is left out, instead of hiding the whole clip.

use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, Sender, SyncSender, channel, sync_channel};
use std::sync::{Arc, Mutex, PoisonError};

use filmcraft_export::Progress;
use filmcraft_frame::VideoFrame;
use filmcraft_media::{FrameRequest, SharedSource};
use filmcraft_project::mask::SubjectKind;
use filmcraft_time::{FrameRate, Tick};

use super::follow::{Doubt, Follower, Seen, Step};
use super::segment::{Matte, ObjectMap, Picture, Segmenter};
use super::store::{LONGEST, Packed, Record, Writer};

/// Pictures read at once when going backwards.
const BLOCK: i64 = 16;
/// Part of the picture people have to cover to count as found.
const FEW: f32 = 0.0004;
/// The longest a picture may stand before it is looked at again.
const STANDS: i64 = 48;

/// A place that was pointed at.
#[derive(Clone, Copy, Debug)]
pub struct Point {
    pub time: Tick,
    /// As fractions of the picture's size.
    pub at: (f64, f64),
}

/// What to analyse, and with what.
pub struct Task {
    pub source: SharedSource,
    pub segmenter: Arc<dyn Segmenter>,
    pub kind: SubjectKind,
    /// In time order.
    pub points: Vec<Point>,
    /// The media time to cover.
    pub range: (Tick, Tick),
    pub writer: Writer,
    held: Mutex<Held>,
    /// Pictures whose mattes were written by this run, or that it began from.
    cut: Mutex<HashSet<i64>>,
}

/// Pictures of the clip in which nothing was found, until it is known that the subject is in the
/// clip at all.
#[derive(Default)]
struct Held {
    found: bool,
    empty: Vec<(Tick, Tick, Packed, Option<Doubt>)>,
}

/// What a run did.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Done {
    pub pictures: u64,
    pub stopped: bool,
}

/// How much smaller than the picture its matte is, and the matte's size.
pub fn matte_size(w: u32, h: u32) -> Option<(usize, (usize, usize))> {
    let long = w.max(h).max(1) as usize;
    let mut n = 1;
    while long / n > LONGEST {
        n *= 2;
    }
    (n <= 16 && w > 0 && h > 0).then(|| (n, ((w as usize / n).max(1), (h as usize / n).max(1))))
}

/// A decoded frame as a picture of the matte's size.
pub fn picture_of(frame: &VideoFrame, size: (usize, usize)) -> Option<Vec<u8>> {
    let long = frame.width.max(frame.height) as usize;
    let mut n = 1;
    while long / (n * 2) >= size.0.max(size.1) {
        n *= 2;
    }
    let (w, h) = frame.decimated_size(n);
    let rgba = match frame.to_opaque_srgb8(n) {
        Some(px) => px,
        None => {
            // shown over grey where it is see-through
            let (_, _, mut px) = frame.to_linear_f32_decimated(n);
            for p in px.as_chunks_mut::<4>().0 {
                let rest = 0.2 * (1.0 - p[3]);
                *p = [p[0] + rest, p[1] + rest, p[2] + rest, 1.0];
            }
            let mut out = vec![0u8; px.len()];
            filmcraft_frame::linear_premul_to_srgb8(&px, &mut out);
            out
        }
    };
    if (w, h) == size {
        return Some(rgba);
    }
    // a source that did not decode at the size its description gives
    let mut out = Vec::with_capacity(size.0 * size.1 * 4);
    for y in 0..size.1 {
        for x in 0..size.0 {
            let i = (y * h / size.1 * w + x * w / size.0) * 4;
            out.extend_from_slice(rgba.get(i..i + 4)?);
        }
    }
    Some(out)
}

/// One picture and the media time it is shown for.
struct Cell {
    from: Tick,
    to: Tick,
    frame: Arc<VideoFrame>,
}

/// Reads the pictures of a media file with the time each is shown for.
struct Reader {
    source: SharedSource,
    rate: FrameRate,
    still: bool,
    /// Asking twice for one time gives one and the same picture, so that two pictures can be told
    /// apart; else every picture is taken to last one frame.
    same: bool,
}

impl Reader {
    fn new(source: SharedSource) -> Self {
        let info = source.info();
        let (rate, still) = (info.frame_rate(), info.kind == filmcraft_media::MediaKind::Still);
        Self { source, rate, still, same: false }
    }
    fn frame(&self, t: Tick) -> Result<Arc<VideoFrame>, String> {
        self.source.video_frame(FrameRequest { time: t, scale: 1.0 }).map_err(|e| format!("a picture of the clip could not be read: {e}"))
    }
    fn grid(&self, t: Tick) -> Tick {
        self.rate.tick_of(self.rate.frame_at(t))
    }
    fn next(&self, t: Tick) -> Tick {
        self.rate.tick_of(self.rate.frame_at(t) + 1).max(t + Tick(1))
    }
    /// The picture shown from `t`, and until when. `t` is where a picture begins.
    fn cell(&mut self, t: Tick) -> Result<Cell, String> {
        let frame = self.frame(t)?;
        if self.still {
            return Ok(Cell { from: Tick(i64::MIN / 4), to: Tick(i64::MAX / 4), frame });
        }
        let regular = self.next(t);
        if !self.same {
            self.same = Arc::ptr_eq(&frame, &self.frame(t)?);
        }
        let shows = |r: &Self, at: Tick| r.frame(at).is_ok_and(|f| Arc::ptr_eq(&f, &frame));
        // the time an end may be off by, as in the search below
        let near = Tick((self.rate.frame_duration().0 / 128).min((regular - t).0 / 2));
        if !self.same || shows(self, regular - near) && !shows(self, regular) {
            return Ok(Cell { from: t, to: regular, frame });
        }
        // Pictures of uneven length: find the end of this one between the last time it is seen and
        // the first time it is not.
        let step = Tick((self.rate.frame_duration().0 / 2).max(1));
        let (mut seen, mut gone) = (t, t + step);
        while shows(self, gone) {
            seen = gone;
            gone += step;
            if (gone - t).0 > step.0 * 2 * STANDS {
                return Ok(Cell { from: t, to: seen, frame });
            }
        }
        while (gone - seen).0 > step.0 / 64 {
            let mid = Tick(seen.0 + (gone.0 - seen.0) / 2);
            if shows(self, mid) { seen = mid } else { gone = mid }
        }
        Ok(Cell { from: t, to: gone, frame })
    }
}

/// Which pictures a run looks at.
enum Way {
    /// From here up to there.
    Forward(Tick, Tick),
    /// From here (the last picture's start) down to there.
    Backward(Tick, Tick),
    /// These, in this order.
    Listed(Vec<Record>),
}

/// How a run begins.
#[derive(Clone, Copy)]
enum Begin {
    /// At the thing pointed at.
    Point((f64, f64)),
    /// At a picture that is done; its record stays as it is.
    Known(Record),
}

/// When a run ends before its last picture.
#[derive(Clone, Copy, PartialEq)]
enum Until {
    End,
    /// When the subject is lost, or found where a record already has it.
    LostOrKnown,
}

/// What a worker is told to do with its picture.
enum Cut {
    Things(Step),
    Nothing,
}

enum News {
    /// Picture `0` was looked at; the worker waits for an answer.
    /// The first picture comes with its map.
    Seen(usize, Seen, Option<ObjectMap>, SyncSender<Cut>),
    Ready(usize, Packed, Option<Doubt>),
    Failed(String),
    /// Picture `0`, shown from and until.
    Read(usize, Tick, Tick),
}

impl Task {
    pub fn new(source: SharedSource, segmenter: Arc<dyn Segmenter>, (kind, points): (SubjectKind, Vec<Point>), range: (Tick, Tick), writer: Writer) -> Self {
        let found = writer.store().records(range.0, range.1).iter().any(|r| r.middle.is_some());
        Self { source, segmenter, kind, points, range, writer, held: Mutex::new(Held { found, empty: Vec::new() }), cut: Mutex::default() }
    }

    pub fn run(self, progress: &Progress) -> Result<Done, String> {
        let done = self.cut_out(progress)?;
        if !done.stopped && !self.held.lock().unwrap_or_else(PoisonError::into_inner).found {
            return Err(match self.kind {
                SubjectKind::People => "No people were found in this clip.".into(),
                SubjectKind::Object => "The object was not found in this clip. Point at it in a picture of the clip.".into(),
            });
        }
        Ok(done)
    }

    /// Write a picture away, or hold it back while the subject was not found anywhere in the clip.
    fn keep(&self, from: Tick, to: Tick, matte: Packed, doubt: Option<Doubt>) -> std::io::Result<()> {
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        let shown = from < self.range.1 && to > self.range.0;
        if shown && !held.found {
            if !matte.covers() {
                held.empty.push((from, to, matte, doubt));
                return Ok(());
            }
            held.found = true;
            for (from, to, matte, doubt) in held.empty.drain(..) {
                self.writer.add(from, to, &matte, doubt)?;
            }
        }
        self.writer.add(from, to, &matte, doubt)?;
        self.cut.lock().unwrap_or_else(PoisonError::into_inner).insert(from.0);
        Ok(())
    }

    fn cut_out(&self, progress: &Progress) -> Result<Done, String> {
        let mut done = Done::default();
        let store = self.writer.store().clone();
        let (a, b) = self.reach();
        let rate = self.source.info().frame_rate();
        let count = |a: Tick, b: Tick| ((b - a).0 / rate.frame_duration().0.max(1)).max(1) as u64;
        let still = self.source.info().kind == filmcraft_media::MediaKind::Still;
        let todo = store.missing(a, b);
        progress.total.store(if still { todo.len() as u64 } else { todo.iter().map(|(a, b)| count(*a, *b)).sum() }, Ordering::Relaxed);
        if self.kind == SubjectKind::People {
            for (a, b) in todo {
                self.people(a, b, progress, &mut done)?;
            }
            return Ok(done);
        }
        for (a, b) in todo {
            self.stretch(a, b, progress, &mut done)?;
            if done.stopped {
                return Ok(done);
            }
        }
        self.look_back(a, b, progress, &mut done)?;
        Ok(done)
    }

    /// What was asked for, on whole pictures, and the places pointed at with what lies between.
    fn reach(&self) -> (Tick, Tick) {
        let r = Reader::new(self.source.clone());
        let mut span = (r.grid(self.range.0), self.range.1);
        for p in &self.points {
            span = (span.0.min(r.grid(p.time)), span.1.max(p.time + Tick(1)));
        }
        span
    }

    /// One stretch without records.
    fn stretch(&self, a: Tick, b: Tick, progress: &Progress, done: &mut Done) -> Result<(), String> {
        let store = self.writer.store();
        let grid = Reader::new(self.source.clone());
        let inside: Vec<Point> = self.points.iter().copied().filter(|p| p.time >= a && p.time < b).collect();
        let Some(first) = inside.first().copied() else {
            let found = |r: &Record| r.middle.is_some() && r.doubt.is_none();
            // go on from the last picture before it in which the subject was surely seen, else back
            // from the first one after it
            if let Some(r) = store.records(Tick(i64::MIN / 8), a).into_iter().rev().find(found) {
                return self.follow(Begin::Known(r), Way::Forward(r.from, b), Until::End, progress, done);
            }
            if let Some(r) = store.records(b, Tick(i64::MAX / 8)).into_iter().find(found) {
                return self.follow(Begin::Known(r), Way::Backward(r.from, a), Until::End, progress, done);
            }
            return Err("Nothing in this clip was pointed at.".into());
        };
        for (i, p) in inside.iter().enumerate() {
            let end = inside.get(i + 1).map_or(b, |n| grid.grid(n.time).max(a));
            let from = grid.grid(p.time).max(a);
            if end > from {
                self.follow(Begin::Point(p.at), Way::Forward(from, end), Until::End, progress, done)?;
            }
            if done.stopped {
                return Ok(());
            }
        }
        let start = grid.grid(first.time).max(a);
        if start > a
            && let Some(r) = store.records(start, start + Tick(1)).first().copied()
            && r.from > a
        {
            self.follow(Begin::Known(r), Way::Backward(r.from, a), Until::End, progress, done)?;
        }
        Ok(())
    }

    /// Where the subject was lost and then found again, or pointed at again, follow it back from
    /// there: it is often in sight before it can be recognised.
    fn look_back(&self, a: Tick, b: Tick, progress: &Progress, done: &mut Done) -> Result<(), String> {
        let records = self.writer.store().records(a, b);
        let lost = |r: &Record| r.doubt == Some(Doubt::NotFound);
        let first = self.points.first().map_or(a, |p| p.time);
        for i in 1..records.len() {
            let (before, after) = (records[i - 1], records[i]);
            let again = self.points.iter().any(|p| p.time >= after.from && p.time < after.to);
            if done.stopped {
                break;
            }
            if before.from >= first && !lost(&after) && (lost(&before) || again) {
                let mut back: Vec<Record> = records[..i].iter().rev().copied().take_while(|r| r.from >= first).collect();
                back.insert(0, after);
                self.follow(Begin::Known(after), Way::Listed(back), Until::LostOrKnown, progress, done)?;
            } else if after.to <= first && !lost(&before) && lost(&after) {
                let on = records[i - 1..].iter().copied().take_while(|r| r.to <= first).collect();
                self.follow(Begin::Known(before), Way::Listed(on), Until::LostOrKnown, progress, done)?;
            }
        }
        Ok(())
    }

    fn follow(&self, begin: Begin, way: Way, until: Until, progress: &Progress, done: &mut Done) -> Result<(), String> {
        let store = self.writer.store();
        let size = store.size();
        if let Begin::Known(r) = begin {
            self.cut.lock().unwrap_or_else(PoisonError::into_inner).insert(r.from.0);
        }
        let mut follower: Option<Follower> = None;
        let decide = |from: Tick, seen: &Seen, map: Option<&ObjectMap>| -> Result<Option<(Step, bool)>, String> {
            let Some(f) = &mut follower else {
                return match begin {
                    Begin::Point(at) => {
                        let n = map.map_or(0, |m| m.at(at.0, at.1));
                        let Some(f) = Follower::start(seen, n).filter(|_| n > 0) else {
                            return Err(
                                "There is no separate object where you pointed. Point at the middle of it, or pick it in a picture where it is clearer.".into(),
                            );
                        };
                        follower = Some(f);
                        Ok(Some((Step { numbers: vec![n], within: None, doubt: None }, true)))
                    }
                    Begin::Known(r) => {
                        let was = store.raw(&r).ok_or("the mattes made before could not be read")?;
                        // when it is not found again there, nothing can be followed from it
                        let f = Follower::resume(seen, &was).ok_or("the subject was not found again where it was before")?;
                        follower = Some(f);
                        Ok(Some((Step { numbers: Vec::new(), within: None, doubt: None }, false)))
                    }
                };
            };
            let step = f.step(seen);
            if until == Until::LostOrKnown {
                if step.doubt == Some(Doubt::NotFound) {
                    return Ok(None);
                }
                let known = store.records(from, from + Tick(1)).first().copied().filter(|r| r.doubt.is_none());
                if known.and_then(|r| store.raw(&r)).is_some_and(|m| f.agrees(&m)) {
                    return Ok(None);
                }
            }
            Ok(Some((step, true)))
        };
        let new = until == Until::End;
        let r = self.pipeline(way, size, decide, new, progress, done);
        // looking back is an improvement: without it the pictures stay marked as they are
        if until == Until::LostOrKnown { r.or(Ok(())) } else { r }
    }

    /// Read, look, decide in order, cut out and write away.
    fn pipeline(
        &self,
        way: Way,
        size: (usize, usize),
        mut decide: impl FnMut(Tick, &Seen, Option<&ObjectMap>) -> Result<Option<(Step, bool)>, String>,
        new: bool,
        progress: &Progress,
        done: &mut Done,
    ) -> Result<(), String> {
        let workers = std::thread::available_parallelism().map_or(2, |n| (n.get() / 2).clamp(1, 4));
        let (news, inbox) = channel::<News>();
        let (work, jobs) = sync_channel::<(usize, Tick, Arc<VideoFrame>)>(workers);
        let jobs = Arc::new(Mutex::new(jobs));
        let stop = std::sync::atomic::AtomicBool::new(false);
        let mut failed: Option<String> = None;
        std::thread::scope(|scope| {
            for _ in 0..workers {
                let (jobs, news) = (jobs.clone(), news.clone());
                scope.spawn(move || self.look(&jobs, &news, size));
            }
            drop(jobs);
            let stop = &stop;
            scope.spawn(move || {
                let mut n = 0;
                let sent = self.read(way, &mut |cell| {
                    let ok =
                        !stop.load(Ordering::Acquire) && news.send(News::Read(n, cell.from, cell.to)).is_ok() && work.send((n, cell.from, cell.frame)).is_ok();
                    n += 1;
                    ok
                });
                if let Err(e) = sent {
                    let _ = news.send(News::Failed(e));
                }
            });
            let mut cells: BTreeMap<usize, (Tick, Tick)> = BTreeMap::new();
            let mut waiting: BTreeMap<usize, (Seen, Option<ObjectMap>, SyncSender<Cut>)> = BTreeMap::new();
            let mut next = 0;
            let mut end = false;
            for n in inbox {
                match n {
                    News::Read(i, from, to) => {
                        cells.insert(i, (from, to));
                    }
                    News::Failed(e) => {
                        failed.get_or_insert(e);
                        end = true;
                    }
                    News::Seen(i, seen, map, answer) => {
                        waiting.insert(i, (seen, map, answer));
                    }
                    News::Ready(i, matte, doubt) => {
                        let Some((from, to)) = cells.remove(&i) else { continue };
                        if let Err(e) = self.keep(from, to, matte, doubt) {
                            failed.get_or_insert(format!("the mattes could not be saved: {e}"));
                            end = true;
                        }
                        done.pictures += 1;
                        if new {
                            let k = progress.done.fetch_add(1, Ordering::Relaxed) + 1;
                            progress.total.fetch_max(k, Ordering::Relaxed);
                        }
                    }
                }
                if progress.cancel.load(Ordering::Relaxed) {
                    done.stopped = true;
                    end = true;
                }
                while let Some((seen, map, answer)) = waiting.remove(&next) {
                    let from = cells.get(&next).map_or(Tick::ZERO, |c| c.0);
                    let told = if end { Ok(None) } else { decide(from, &seen, map.as_ref()) };
                    let cut = match told {
                        Ok(Some((step, true))) => Cut::Things(step),
                        Ok(Some((_, false))) => Cut::Nothing,
                        Ok(None) => {
                            end = true;
                            Cut::Nothing
                        }
                        Err(e) => {
                            failed.get_or_insert(e);
                            end = true;
                            Cut::Nothing
                        }
                    };
                    let _ = answer.send(cut);
                    next += 1;
                }
                if end {
                    stop.store(true, Ordering::Release);
                    // nobody is left waiting for an answer that does not come
                    for (_, _, answer) in std::mem::take(&mut waiting).into_values() {
                        let _ = answer.send(Cut::Nothing);
                    }
                }
            }
        });
        failed.map_or(Ok(()), Err)
    }

    /// Hand the pictures of `way` to `take`, in its order, until it wants no more.
    fn read(&self, way: Way, take: &mut dyn FnMut(Cell) -> bool) -> Result<(), String> {
        let mut r = Reader::new(self.source.clone());
        match way {
            Way::Forward(a, b) => {
                let mut t = a;
                while t < b {
                    let c = r.cell(t)?;
                    t = c.to;
                    if !take(c) {
                        break;
                    }
                }
            }
            Way::Backward(start, a) => {
                let first = r.cell(start)?;
                let mut end = first.from;
                if !take(first) || r.still {
                    return Ok(());
                }
                while end > a {
                    let begin = r.grid(end - Tick(r.rate.frame_duration().0 * BLOCK)).max(a);
                    let (mut t, mut block) = (begin, Vec::new());
                    while t < end {
                        let mut c = r.cell(t)?;
                        c.to = c.to.min(end);
                        t = c.to;
                        block.push(c);
                    }
                    for c in block.into_iter().rev() {
                        if !take(c) {
                            return Ok(());
                        }
                    }
                    end = begin;
                }
            }
            Way::Listed(records) => {
                for rec in records {
                    let frame = r.frame(rec.from)?;
                    if !take(Cell { from: rec.from, to: rec.to, frame }) {
                        break;
                    }
                }
            }
        }
        Ok(())
    }

    /// A worker of [`Self::pipeline`].
    fn look(&self, jobs: &Mutex<Receiver<(usize, Tick, Arc<VideoFrame>)>>, news: &Sender<News>, size: (usize, usize)) {
        loop {
            let job = jobs.lock().unwrap_or_else(PoisonError::into_inner).recv();
            let Ok((i, from, frame)) = job else { return };
            let one = std::panic::AssertUnwindSafe(|| self.look_at((i, from), &frame, size, news));
            let r = std::panic::catch_unwind(one).unwrap_or_else(|_| Err("internal error (see the crash log)".into()));
            if let Err(e) = r {
                let _ = news.send(News::Failed(e));
                // the others may wait behind this picture: say that nothing was seen in it
                let (answer, _gone) = sync_channel(1);
                let _ = news.send(News::Seen(i, Seen::nothing(from), None, answer));
            }
        }
    }

    fn look_at(&self, (i, from): (usize, Tick), frame: &VideoFrame, size: (usize, usize), news: &Sender<News>) -> Result<(), String> {
        let rgba = picture_of(frame, size).ok_or("a picture of the clip could not be read")?;
        let picture = Picture { w: size.0, h: size.1, rgba: &rgba };
        let ready = |m: &Matte, doubt| Packed::new(m).map(|p| News::Ready(i, p, doubt)).map_err(|e| format!("the matte could not be packed: {e}"));
        if self.kind == SubjectKind::People {
            let found = fitted(self.segmenter.people(picture)?, size);
            let none = found.middle().is_none_or(|m| m.1 < FEW * (size.0 * size.1) as f32);
            let matte = if none { Matte::empty(size.0, size.1) } else { found };
            let _ = news.send(ready(&matte, none.then_some(Doubt::NotFound))?);
            return Ok(());
        }
        let found = self.segmenter.objects(picture)?;
        let map = found.map();
        let (answer, told) = sync_channel(1);
        if news.send(News::Seen(i, Seen::new(map, picture, from), (i == 0).then(|| map.clone()), answer)).is_err() {
            return Ok(());
        }
        let Ok(Cut::Things(step)) = told.recv() else { return Ok(()) };
        let mut matte = if step.numbers.is_empty() { Matte::empty(size.0, size.1) } else { fitted(found.matte(&step.numbers)?, size) };
        if let Some(within) = &step.within {
            matte = within.cut(&matte, self.written(within.key)?.as_ref());
        }
        let _ = news.send(ready(&matte, step.doubt)?);
        Ok(())
    }

    /// The matte of a picture before this one in the run, which another worker may still be cutting.
    fn written(&self, from: Tick) -> Result<Arc<Matte>, String> {
        let store = self.writer.store();
        for _ in 0..20_000 {
            if self.cut.lock().unwrap_or_else(PoisonError::into_inner).contains(&from.0) {
                let r = store.records(from, from + Tick(1)).first().copied().ok_or("the mattes made before could not be read")?;
                return store.raw(&r).ok_or_else(|| "the mattes made before could not be read".into());
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        Err("the matte of an earlier picture did not arrive".into())
    }

    fn people(&self, a: Tick, b: Tick, progress: &Progress, done: &mut Done) -> Result<(), String> {
        let size = self.writer.store().size();
        self.pipeline(Way::Forward(a, b), size, |_, _, _| Ok(None), true, progress, done)
    }
}

/// `m` at another size.
fn fitted(m: Matte, size: (usize, usize)) -> Matte {
    if (m.w, m.h) == size {
        return m;
    }
    let px = filmcraft_render::matte::raster(&m, Default::default(), 1.0, size.0, size.1);
    Matte::new(size.0, size.1, px.into_iter().map(|v| (v * 255.0 + 0.5) as u8).collect()).unwrap_or_else(|| Matte::empty(size.0, size.1))
}
