//! Following, keeping and showing subjects, with made-up pictures of discs whose every pixel is
//! known, and a segmenter that finds them but numbers them differently in every picture. (The
//! system's own segmenter is tested in `filmcraft-platform`.)

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use filmcraft_frame::{AudioBuffer, VideoFrame};
use filmcraft_media::{FrameRequest, Generator, MediaInfo, MediaKind, MediaSource, VideoStreamInfo};
use filmcraft_project::{ClipId, ItemId, ItemKind, Label, MediaClip, MediaRef, SequenceSettings, TrackKind};
use filmcraft_render::matte::MatteSource;
use filmcraft_time::{FrameRate, Tick, TimeRange};
use serde_json::{Value, json};

use super::follow::Doubt;
use super::segment::{Found, Matte, ObjectMap, Picture, Segmenter, Support};
use super::*;

const W: usize = 320;
const H: usize = 180;

/// Where a disc is in a picture: x, y, radius.
type Path = fn(i64) -> Option<[f64; 3]>;

#[derive(Clone, Copy)]
struct Disc {
    color: [u8; 3],
    path: Path,
}

#[derive(Clone, Copy, PartialEq)]
enum Eyes {
    Good,
    /// Nothing is found in this picture.
    Shut,
    /// Everything that touches is found as one thing.
    Blurred,
}

/// A made-up film. Later discs are in front.
struct World {
    discs: Vec<Disc>,
    frames: i64,
    eyes: fn(i64) -> Eyes,
    /// Pixels the edge of a cut-out is off by, in one picture or another.
    unsteady: f64,
    /// When each picture begins; empty: 25 a second.
    starts: Vec<Tick>,
    drawn: Mutex<HashMap<i64, Arc<VideoFrame>>>,
    looks: std::sync::atomic::AtomicUsize,
    info: MediaInfo,
}

const RED: [u8; 3] = [210, 40, 40];
const BLUE: [u8; 3] = [40, 60, 200];
const WALL: [u8; 3] = [90, 100, 90];

fn rate() -> FrameRate {
    FrameRate::new(25, 1)
}

impl World {
    fn new(frames: i64, discs: &[(Path, [u8; 3])]) -> Self {
        let video = VideoStreamInfo {
            width: W as u32,
            height: H as u32,
            frame_rate: rate(),
            par: (1, 1),
            codec: "made up".into(),
            pixel_format: "rgba".into(),
            color: Default::default(),
            has_alpha: false,
            bitrate: None,
            hdr: None,
            color_assumed: None,
            dolby_vision: None,
            dolby_vision_switches: false,
        };
        let info = MediaInfo {
            name: "discs".into(),
            kind: MediaKind::Movie,
            duration: rate().tick_of(frames),
            video: Some(video),
            audio_streams: vec![],
            container: "made up".into(),
            start_timecode: None,
            drop_frame_timecode: false,
            file_size: None,
        };
        let discs = discs.iter().map(|(path, color)| Disc { color: *color, path: *path }).collect();
        Self { discs, frames, eyes: |_| Eyes::Good, unsteady: 0.0, starts: vec![], drawn: Default::default(), looks: Default::default(), info }
    }
    fn index(&self, t: Tick) -> i64 {
        let i = if self.starts.is_empty() { rate().frame_at(t) } else { self.starts.partition_point(|s| *s <= t) as i64 - 1 };
        i.clamp(0, self.frames - 1)
    }
    /// How much of each pixel the disc covers, not counting what is in front of it.
    fn whole(&self, disc: usize, i: i64, off: f64) -> Vec<f32> {
        let Some([x, y, r]) = (self.discs[disc].path)(i) else { return vec![0.0; W * H] };
        (0..W * H).map(|k| (r + off + 0.5 - ((k % W) as f64 + 0.5 - x).hypot((k / W) as f64 + 0.5 - y)).clamp(0.0, 1.0) as f32).collect()
    }
    /// What is to be seen of a disc.
    fn truth(&self, disc: usize, i: i64, off: f64) -> Vec<f32> {
        let mut c = self.whole(disc, i, off);
        for front in disc + 1..self.discs.len() {
            c.iter_mut().zip(self.whole(front, i, 0.0)).for_each(|(c, f)| *c *= 1.0 - f);
        }
        c
    }
    fn draw(&self, i: i64) -> VideoFrame {
        let mut px: Vec<[f32; 3]> = vec![WALL.map(f32::from); W * H];
        for (d, disc) in self.discs.iter().enumerate() {
            for (p, c) in px.iter_mut().zip(self.whole(d, i, 0.0)) {
                *p = std::array::from_fn(|k| p[k] + (f32::from(disc.color[k]) - p[k]) * c);
            }
        }
        // the picture's number, for the made-up segmenter to read
        for bit in 0..12 {
            px[bit] = if i >> bit & 1 == 1 { [255.0; 3] } else { [0.0; 3] };
        }
        VideoFrame::rgba8(W as u32, H as u32, px.iter().flat_map(|p| [p[0] as u8, p[1] as u8, p[2] as u8, 255]).collect())
    }
}

struct Film(Arc<World>);

impl MediaSource for Film {
    fn info(&self) -> &MediaInfo {
        &self.0.info
    }
    fn video_frame(&self, req: FrameRequest) -> filmcraft_media::Result<Arc<VideoFrame>> {
        let i = self.0.index(req.time);
        Ok(self.0.drawn.lock().unwrap().entry(i).or_insert_with(|| Arc::new(self.0.draw(i))).clone())
    }
    fn audio(&self, _: i64, frames: usize, sample_rate: u32) -> filmcraft_media::Result<AudioBuffer> {
        Ok(AudioBuffer::silence(sample_rate, 2, frames))
    }
}

struct Eye(Arc<World>);

struct Things {
    world: Arc<World>,
    index: i64,
    /// The discs of each number.
    numbers: Vec<Vec<usize>>,
    map: ObjectMap,
}

impl Eye {
    fn read(p: Picture) -> i64 {
        (0..12).map(|b| i64::from(p.rgba[b * 4] > 127) << b).sum()
    }
}

impl Segmenter for Eye {
    fn check(&self) -> Support {
        Support { objects: Ok(()), people: Ok(()) }
    }
    fn objects(&self, p: Picture) -> std::result::Result<Box<dyn Found>, String> {
        let (w, index) = (&self.0, Self::read(p));
        w.looks.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let seen: Vec<Vec<f32>> = (0..w.discs.len()).map(|d| w.truth(d, index, 0.0)).collect();
        let mut numbers: Vec<Vec<usize>> = Vec::new();
        let eyes = (w.eyes)(index);
        for d in (0..seen.len()).filter(|d| eyes != Eyes::Shut && seen[*d].iter().sum::<f32>() > 30.0) {
            let touching = |o: &usize| {
                let (Some(a), Some(b)) = ((w.discs[d].path)(index), (w.discs[*o].path)(index)) else { return false };
                (a[0] - b[0]).hypot(a[1] - b[1]) < a[2] + b[2] + 2.0
            };
            match numbers.iter_mut().find(|n| eyes == Eyes::Blurred && n.iter().any(touching)) {
                Some(n) => n.push(d),
                None => numbers.push(vec![d]),
            }
        }
        // another numbering in every picture
        let n = numbers.len().max(1);
        numbers.rotate_left(index as usize % n);
        let (mw, mh) = (160, 90);
        let label = (0..mw * mh)
            .map(|k| {
                let at = (k / mw * 2 + 1) * W + k % mw * 2 + 1;
                numbers.iter().position(|n| n.iter().any(|d| seen[*d][at] > 0.5)).map_or(0, |n| n as u8 + 1)
            })
            .collect();
        Ok(Box::new(Things { world: w.clone(), index, numbers, map: ObjectMap { w: mw, h: mh, label } }))
    }
    fn people(&self, p: Picture) -> std::result::Result<Matte, String> {
        // the red ones are people
        let i = Self::read(p);
        let mut px = vec![0.0f32; W * H];
        for d in (0..self.0.discs.len()).filter(|d| self.0.discs[*d].color == RED) {
            px.iter_mut().zip(self.0.truth(d, i, 0.0)).for_each(|(p, c)| *p = p.max(c));
        }
        Ok(matte_of(&px))
    }
}

impl Found for Things {
    fn map(&self) -> &ObjectMap {
        &self.map
    }
    fn matte(&self, numbers: &[u8]) -> std::result::Result<Matte, String> {
        let off = self.world.unsteady * [0.9, -1.0, 0.3, -0.4, 1.0, -0.7, 0.1][self.index as usize % 7];
        let mut px = vec![0.0f32; W * H];
        for d in numbers.iter().flat_map(|n| &self.numbers[usize::from(*n) - 1]) {
            px.iter_mut().zip(self.world.truth(*d, self.index, off)).for_each(|(p, c)| *p = p.max(c));
        }
        Ok(matte_of(&px))
    }
}

fn matte_of(px: &[f32]) -> Matte {
    Matte::new(W, H, px.iter().map(|v| (v * 255.0 + 0.5) as u8).collect()).unwrap()
}

/// Intersection over union of a matte and the truth.
fn overlap(m: &Matte, truth: &[f32]) -> f64 {
    let (mut both, mut any) = (0.0, 0.0);
    for (&p, &t) in m.px.iter().zip(truth) {
        let p = f64::from(p) / 255.0;
        both += p.min(f64::from(t));
        any += p.max(f64::from(t));
    }
    if any < 1.0 { 1.0 } else { both / any }
}

/// Another colour matte for each test, so that no two share a key.
fn unique() -> Generator {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed) as f32;
    Generator::ColorMatte { color: [n / 4096.0, 0.123, 0.456, 1.0] }
}

/// A session with the whole film as one clip, selected.
fn session(world: World) -> (Session, Arc<World>, ClipId) {
    let world = Arc::new(world);
    let mut s = Session::default();
    s.subjects.segmenter = Some(Arc::new(Eye(world.clone())));
    let mut p = (*s.project).clone();
    let media = MediaClip {
        media: MediaRef::Generator(unique()),
        info: world.info.clone(),
        interpret: Default::default(),
        mark_in: None,
        mark_out: None,
        markers: vec![],
        offline: false,
        proxy: None,
        proxy_made_from: None,
        identity: None,
        last_read: None,
    };
    let item = p.add_item("discs", Label::Iris, ItemKind::Media(Box::new(media)), None);
    let settings = SequenceSettings { width: W as u32, height: H as u32, frame_rate: rate(), ..Default::default() };
    let seq = p.new_sequence("Seq", settings, 1, 1, None);
    let clip = place(&mut p, seq, item, world.info.duration);
    s.project = Arc::new(p);
    s.media.insert(item, Arc::new(Film(world.clone())));
    s.state.active_sequence = Some(seq);
    s.state.open_sequences = vec![seq];
    s.state.selection = vec![clip];
    (s, world, clip)
}

fn place(p: &mut Project, seq: ItemId, item: ItemId, len: Tick) -> ClipId {
    let mut vi = p.make_track_item(item, TrackKind::Video, Tick::ZERO, TimeRange::new(Tick::ZERO, len), rate()).unwrap();
    for e in &mut vi.effects {
        filmcraft_project::resolve_auto_points(e, (W as u32, H as u32), (W as u32, H as u32));
    }
    let id = vi.id;
    p.sequence_mut(seq).unwrap().video_tracks[0].items.push(vi);
    id
}

fn run(s: &mut Session, id: &str, p: Value) -> Value {
    s.execute(id, p.clone()).unwrap_or_else(|e| panic!("{id} {p}: {e}"))
}

/// Point at a disc in picture `i` and analyse the clip.
fn cut_out(s: &mut Session, world: &World, disc: usize, i: i64) -> Arc<Store> {
    let [x, y, _] = (world.discs[disc].path)(i).unwrap();
    run(s, "masks.pickSubject", json!({"at": [x, y], "time": rate().tick_of(i).0, "wait": true}));
    run(s, "masks.analyze", json!({"wait": true}));
    the_store(s)
}

fn the_store(s: &Session) -> Arc<Store> {
    let sel = s.state.selected_mask.unwrap();
    let (it, _, m) = find(s, sel).unwrap();
    store_of(s, it, m).expect("the subject was analysed")
}

fn at(store: &Store, i: i64) -> Arc<Matte> {
    store.matte(rate().tick_of(i)).unwrap_or_else(|| panic!("picture {i} has no matte"))
}

fn doubt(store: &Store, i: i64) -> Option<Doubt> {
    let t = rate().tick_of(i);
    store.records(t, t + Tick(1))[0].doubt
}

#[test]
fn a_subject_is_followed_both_ways_past_another_of_the_same_colour() {
    // two red discs cross; the one pointed at passes behind, and is picked in the middle of the clip
    let (mut s, w, _) = session(World::new(
        60,
        &[(|i| Some([40.0 + 4.0 * i as f64, 90.0, 24.0]), RED), (|i| Some([280.0 - 4.0 * i as f64, 104.0, 20.0]), RED), (|_| Some([160.0, 30.0, 14.0]), BLUE)],
    ));
    let store = cut_out(&mut s, &w, 0, 48);
    for i in 0..60 {
        let own = w.truth(0, i, 0.0);
        let got = overlap(&at(&store, i), &own);
        // while they cross, less than the whole may be claimed, but never the other one
        let other = overlap(&at(&store, i), &w.truth(1, i, 0.0));
        assert!(other < 0.35, "picture {i} shows the other disc: {other:.2}");
        assert!(got > 0.9 || doubt(&store, i).is_some(), "picture {i}: {got:.3} and no doubt");
        if !(24..=36).contains(&i) {
            assert!(got > 0.95, "picture {i}: {got:.3}");
        }
    }
    assert_eq!(status(&s, s.state.selected_mask.unwrap()), Some(Status::Ready));
}

#[test]
fn a_subject_that_leaves_is_not_replaced_and_is_found_when_it_returns() {
    // it goes out on the left for pictures 20..45; one just like it stands on the right all along
    let path: Path = |i| match i {
        0..20 => Some([90.0 - 6.0 * i as f64, 90.0, 22.0]),
        45.. => Some([-22.0 + 6.0 * (i - 45) as f64, 90.0, 22.0]),
        _ => None,
    };
    let (mut s, w, _) = session(World::new(75, &[(path, RED), (|_| Some([250.0, 90.0, 22.0]), RED)]));
    let store = cut_out(&mut s, &w, 0, 2);
    for i in 0..75 {
        let m = at(&store, i);
        assert!(overlap(&m, &w.truth(1, i, 0.0)) < 0.05, "picture {i} shows the other disc");
        if !(14..=52).contains(&i) {
            assert!(overlap(&m, &w.truth(0, i, 0.0)) > 0.95, "picture {i}: {}", overlap(&m, &w.truth(0, i, 0.0)));
        }
    }
    for i in 22..44 {
        assert_eq!(doubt(&store, i), Some(Doubt::NotFound), "picture {i}");
        assert!(at(&store, i).middle().is_none(), "nothing is there in picture {i}");
    }
    let r = run(&mut s, "masks.uncertain", json!({}));
    let ranges = r["ranges"].as_array().unwrap();
    assert!(!ranges.is_empty() && ranges.iter().all(|r| r["why"] == "notFound"), "{r}");
    let (a, b) = (ranges[0]["startSeconds"].as_f64().unwrap(), ranges.last().unwrap()["endSeconds"].as_f64().unwrap());
    assert!(a > 0.5 && a < 0.92 && b > 1.76 && b < 2.2, "the gap is where it was away: {a}..{b}");
}

#[test]
fn a_few_missed_pictures_are_filled_in_and_marked() {
    let mut world = World::new(40, &[(|i| Some([60.0 + 5.0 * i as f64, 90.0, 26.0]), RED)]);
    world.eyes = |i| if (18..21).contains(&i) { Eyes::Shut } else { Eyes::Good };
    let (mut s, w, _) = session(world);
    let store = cut_out(&mut s, &w, 0, 0);
    for i in 0..40 {
        let got = overlap(&at(&store, i), &w.truth(0, i, 0.0));
        assert!(got > 0.95, "picture {i}: {got:.3}");
        assert_eq!(doubt(&store, i).is_some(), (18..21).contains(&i), "picture {i}");
    }
}

#[test]
fn a_subject_found_as_one_with_another_keeps_its_own_part() {
    // a blue disc passes in front, and while they touch both are found as one thing
    let mut world = World::new(50, &[(|_| Some([150.0, 90.0, 40.0]), RED), (|i| Some([20.0 + 6.0 * i as f64, 110.0, 30.0]), BLUE)]);
    world.eyes = |_| Eyes::Blurred;
    let (mut s, w, _) = session(world);
    let store = cut_out(&mut s, &w, 0, 0);
    let mut joined = 0;
    for i in 0..50 {
        let m = at(&store, i);
        // whatever is kept lies on the subject's own place
        let outside: f64 = m.px.iter().zip(w.whole(0, i, 8.0)).map(|(p, t)| f64::from(*p) / 255.0 * f64::from(1.0 - t)).sum();
        assert!(outside < 150.0, "picture {i} takes in {outside:.0} pixels of the other");
        joined += usize::from(doubt(&store, i).is_some());
        if i > 45 {
            assert!(overlap(&m, &w.truth(0, i, 0.0)) > 0.95, "picture {i}, after they parted");
        }
    }
    assert!(joined > 5, "the pictures where they touch are marked: {joined}");
}

#[test]
fn an_unsteady_edge_is_steadied_without_trailing() {
    let world = |unsteady| {
        let mut w = World::new(30, &[(|i| Some([70.0 + 6.0 * i as f64, 90.0 + (i as f64 * 0.4).sin() * 12.0, 30.0]), RED)]);
        w.unsteady = unsteady;
        w
    };
    let (mut s, w, _) = session(world(1.0));
    let store = cut_out(&mut s, &w, 0, 0);
    let error = |m: &Matte, i: i64| m.px.iter().zip(w.truth(0, i, 0.0)).map(|(p, t)| (f64::from(*p) / 255.0 - f64::from(t)).abs()).sum::<f64>();
    let raw = |i: i64| store.raw(&store.records(rate().tick_of(i), rate().tick_of(i) + Tick(1))[0]).unwrap();
    let (mut before, mut after) = (0.0, 0.0);
    for i in 1..29 {
        before += error(&raw(i), i);
        after += error(&at(&store, i), i);
    }
    assert!(after < before * 0.7, "steadied {after:.0} of {before:.0}");
    // an edge that was right stays right, however fast the subject moves
    let (mut s, w, _) = session(world(0.0));
    let store = cut_out(&mut s, &w, 0, 0);
    for i in 0..30 {
        let got = overlap(&at(&store, i), &w.truth(0, i, 0.0));
        assert!(got > 0.985, "picture {i}: {got:.4}");
    }
}

#[test]
fn a_stopped_analysis_goes_on_and_ends_as_if_it_was_not_stopped() {
    let world = || World::new(50, &[(|i| Some([40.0 + 4.0 * i as f64, 90.0, 24.0]), RED), (|_| Some([250.0, 40.0, 18.0]), BLUE)]);
    let (mut s, w, clip) = session(world());
    let whole = cut_out(&mut s, &w, 0, 20);
    // the same, with the clip trimmed to its first half, then made longer again
    let (mut s, w, _) = session(world());
    let clip2 = s.state.selection[0];
    assert_eq!(clip, clip2);
    let trim = |s: &mut Session, frames: i64| {
        let mut p = (*s.project).clone();
        let (seq, id) = (s.state.active_sequence.unwrap(), s.state.selection[0]);
        p.sequence_mut(seq).unwrap().find_item_mut(id).unwrap().1.duration = rate().tick_of(frames);
        s.project = Arc::new(p);
    };
    trim(&mut s, 25);
    let store = cut_out(&mut s, &w, 0, 20);
    let looks = w.looks.load(Ordering::Relaxed);
    assert!(store.matte(rate().tick_of(30)).is_none(), "nothing beyond what the clip shows");
    let sel = s.state.selected_mask.unwrap();
    assert_eq!(status(&s, sel), Some(Status::Ready));
    trim(&mut s, 50);
    assert!(matches!(status(&s, sel), Some(Status::Partly { missing_seconds }) if (missing_seconds - 1.0).abs() < 0.01), "{:?}", status(&s, sel));
    run(&mut s, "masks.analyze", json!({"wait": true}));
    assert_eq!(status(&s, sel), Some(Status::Ready));
    let again = w.looks.load(Ordering::Relaxed) - looks;
    assert!(again < 32, "only the new pictures were looked at, not {again}");
    for i in 0..50 {
        assert_eq!(at(&store, i).px, at(&whole, i).px, "picture {i}");
    }
}

#[test]
fn cancel_keeps_what_is_done() {
    let (mut s, w, _) = session(World::new(400, &[(|i| Some([40.0 + 0.5 * i as f64, 90.0, 24.0]), RED)]));
    run(&mut s, "masks.pickSubject", json!({"at": [40, 90], "time": 0, "wait": true}));
    run(&mut s, "masks.analyze", json!({}));
    let sel = s.state.selected_mask.unwrap();
    let t0 = std::time::Instant::now();
    while the_store(&s).records(Tick::ZERO, w.info.duration).len() < 20 && t0.elapsed().as_secs() < 30 {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(matches!(status(&s, sel), Some(Status::Analyzing { .. })));
    assert!(s.execute("masks.analyze", json!({})).is_err(), "not twice at once");
    run(&mut s, "masks.cancelAnalysis", json!({}));
    while matches!(status(&s, sel), Some(Status::Analyzing { .. })) && t0.elapsed().as_secs() < 30 {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    poll(&mut s);
    assert!(matches!(status(&s, sel), Some(Status::Partly { .. })), "{:?}", status(&s, sel));
    run(&mut s, "masks.analyze", json!({"wait": true}));
    assert_eq!(status(&s, sel), Some(Status::Ready));
    assert!(overlap(&at(&the_store(&s), 390), &w.truth(0, 390, 0.0)) > 0.98);
}

/// How well the program shows the disc and nothing else at sequence frame `f`, where the clip is
/// supposed to show picture `i`: the largest part of any pixel that is wrong.
fn wrong(s: &Session, w: &World, f: i64, i: i64) -> f32 {
    let img = s.render_program_at(1.0, rate().tick_of(f)).unwrap();
    assert_eq!((img.w, img.h), (W, H));
    let truth = w.truth(0, i, 0.0);
    // the subject is pure red on nothing; away from its edge that has to be exact
    let edge = |k: usize| truth[k] > 0.0 && truth[k] < 1.0;
    let near = |k: usize| (-2i64..=2).any(|dy| (-2i64..=2).any(|dx| edge((k as i64 + dy * W as i64 + dx).clamp(0, (W * H) as i64 - 1) as usize)));
    let red = |k: usize| img.px[k * 4];
    (0..W * H).filter(|k| !near(*k)).map(|k| if truth[k] > 0.5 { (0.64 - red(k)).max(0.0) } else { red(k) }).fold(0.0, f32::max)
}

#[test]
fn the_matte_stays_on_its_picture_whatever_the_clips_speed() {
    let world = || World::new(80, &[(|i| Some([30.0 + 3.0 * i as f64, 90.0, 26.0]), RED), (|_| Some([160.0, 20.0, 10.0]), BLUE)]);
    let edit = |s: &mut Session, f: &dyn Fn(&mut TrackItem)| {
        let mut p = (*s.project).clone();
        let (seq, id) = (s.state.active_sequence.unwrap(), s.state.selection[0]);
        f(p.sequence_mut(seq).unwrap().find_item_mut(id).unwrap().1);
        s.project = Arc::new(p);
    };
    let (mut s, w, clip) = session(world());
    cut_out(&mut s, &w, 0, 10);
    for f in [0, 7, 41, 79] {
        assert!(wrong(&s, &w, f, f) < 0.02, "as it is, frame {f}: {}", wrong(&s, &w, f, f));
    }
    // the picture a clip shows, asked of the clip itself, then compared with the film
    let check = |s: &Session, what: &str| {
        let it = s.active_sequence().unwrap().find_item(clip).unwrap().1.clone();
        let last = rate().frame_at(it.end() - Tick(1));
        for f in (0..=last).step_by(5) {
            let i = w.index(it.source_time_at(rate().tick_of(f)));
            assert!(wrong(s, &w, f, i) < 0.02, "{what}, frame {f} (picture {i}): {}", wrong(s, &w, f, i));
        }
    };
    edit(&mut s, &|it| it.source_in = rate().tick_of(20));
    edit(&mut s, &|it| it.duration = rate().tick_of(40));
    check(&s, "trimmed");
    edit(&mut s, &|it| it.speed = 1.5);
    check(&s, "faster");
    edit(&mut s, &|it| it.reverse = true);
    check(&s, "backwards");
    // cut in two, each half keeps its place
    let (mut s, w, _) = session(world());
    cut_out(&mut s, &w, 0, 10);
    run(&mut s, "sequence.addEdit", json!({"frame": 40}));
    for f in [5, 39, 40, 75] {
        assert!(wrong(&s, &w, f, f) < 0.02, "cut in two, frame {f}");
    }
    // a frame hold shows one picture, with that picture's matte
    let (mut s, w, _) = session(world());
    cut_out(&mut s, &w, 0, 10);
    run(&mut s, "clip.frameHold", json!({"frame": 30}));
    for f in [10, 30, 50, 70] {
        assert!(wrong(&s, &w, f, f.min(30)) < 0.02, "held, frame {f}");
    }
}

#[test]
fn pictures_of_uneven_length_keep_their_own_mattes() {
    // like a phone's film: 25 a second on average, no two pictures equally long
    let mut world = World::new(60, &[(|i| Some([40.0 + 4.0 * i as f64, 90.0, 24.0]), RED)]);
    let mut t = 0i64;
    for i in 0..60i64 {
        world.starts.push(Tick(t));
        t += rate().frame_duration().0 * [6, 11, 8, 15, 7, 9][i as usize % 6] / 10;
    }
    world.info.duration = Tick(t);
    let (mut s, w, _) = session(world);
    let store = cut_out(&mut s, &w, 0, 5);
    let mut checked = 0;
    for k in 0..400 {
        let t = Tick(w.info.duration.0 / 400 * k);
        let i = w.index(t);
        // up to the precision the ends of pictures are found with
        if w.index(t + Tick(rate().frame_duration().0 / 60)) == i && w.index(t - Tick(rate().frame_duration().0 / 60)) == i {
            let got = overlap(&store.matte(t).unwrap(), &w.truth(0, i, 0.0));
            assert!(got > 0.97, "time {k}, picture {i}: {got:.3}");
            checked += 1;
        }
    }
    assert!(checked > 300, "{checked}");
}

#[test]
fn a_mask_without_its_mattes_leaves_the_clip_whole_and_says_so() {
    let (mut s, w, _) = session(World::new(20, &[(|_| Some([160.0, 90.0, 40.0]), RED)]));
    let plain = s.render_program_at(1.0, Tick::ZERO).unwrap();
    run(&mut s, "masks.pickSubject", json!({"at": [160, 90], "time": 0, "wait": true}));
    let sel = s.state.selected_mask.unwrap();
    assert_eq!(status(&s, sel), Some(Status::NeedsAnalysis));
    assert_eq!(s.render_program_at(1.0, Tick::ZERO).unwrap().px, plain.px, "not analysed: the clip is whole");
    run(&mut s, "masks.analyze", json!({"wait": true}));
    assert!(wrong(&s, &w, 0, 0) < 0.02);
    let listed = &run(&mut s, "masks.list", json!({}))["masks"][0];
    assert_eq!((&listed["subject"]["kind"], &listed["subject"]["status"]["state"]), (&json!("object"), &json!("ready")));
    assert!(s.execute("masks.track", json!({})).unwrap_err().to_string().contains("no path"));
    let revision = s.render_revision();
    // the cache is emptied behind the app's back
    std::fs::remove_file(&the_store(&s).path).unwrap();
    sync(&mut s);
    assert_eq!(status(&s, sel), Some(Status::NeedsAnalysis));
    assert!(s.render_revision() > revision, "pictures drawn with the matte are drawn again");
    assert_eq!(s.render_program_at(1.0, Tick::ZERO).unwrap().px, plain.px);
    let dir = crate::media_test_util::tmp_dir("smart-mask-export");
    let path = dir.join("out.mp4").to_string_lossy().into_owned();
    let why = s.execute("file.exportMedia", json!({"path": path, "wait": true})).unwrap_err().to_string();
    assert!(why.contains("discs") && why.contains("needs analysis"), "{why}");
    assert!(!std::path::Path::new(&path).exists(), "no file is written as if it were done");
    // switched off, it stands in nobody's way
    run(&mut s, "masks.set", json!({"mode": "none"}));
    assert!(unready(&s, &s.project.clone(), s.state.active_sequence.unwrap(), None).is_empty());
}

#[test]
fn undo_takes_back_the_mask_and_redo_brings_its_mattes_back() {
    let (mut s, w, clip) = session(World::new(20, &[(|_| Some([160.0, 90.0, 40.0]), RED)]));
    let r = run(&mut s, "masks.removeBackground", json!({"wait": true}));
    assert_eq!(r["subject"], "people", "red discs are people to this segmenter: {r}");
    assert!(wrong(&s, &w, 3, 3) < 0.02);
    s.undo().unwrap();
    assert!(!s.active_sequence().unwrap().find_item(clip).unwrap().1.has_opacity_masks(), "one step");
    s.redo().unwrap();
    poll(&mut s);
    assert!(wrong(&s, &w, 3, 3) < 0.02, "no second analysis is needed");
    // asked for the object instead, the same picture gives a mask that points at it
    s.undo().unwrap();
    let r = run(&mut s, "masks.removeBackground", json!({"subject": "object", "wait": true}));
    assert_eq!(r["subject"], "object");
    let sel = s.state.selected_mask.unwrap();
    let at = find(&s, sel).unwrap().2.picks[0].at;
    assert!((at.x - 160.0).hypot(at.y - 90.0) < 40.0, "{at:?}");
}

#[test]
fn what_cannot_be_done_is_said() {
    let (mut s, _, clip) = session(World::new(10, &[(|_| Some([160.0, 90.0, 40.0]), BLUE)]));
    let why = |s: &mut Session, id: &str, p: Value| s.execute(id, p).unwrap_err().to_string();
    assert!(why(&mut s, "masks.pickSubject", json!({"at": [10, 170], "wait": true})).contains("no separate object"));
    assert!(s.state.selected_mask.is_none(), "and nothing is added");
    run(&mut s, "masks.selectPeople", json!({}));
    assert!(why(&mut s, "masks.analyze", json!({"wait": true})).contains("No people"));
    run(&mut s, "effects.apply", json!({"effect": "device_scene", "clips": [clip.0]}));
    assert!(why(&mut s, "masks.pickSubject", json!({"at": [160, 90], "wait": true})).contains("3D device"));
    assert!(matches!(status(&s, MaskSel { clip, effect: 1, mask: 0 }).or_else(|| status(&s, s.state.selected_mask?)), Some(Status::Unusable { .. })));
    s.subjects.segmenter = None;
    assert!(why(&mut s, "masks.selectPeople", json!({})).contains("Mac"));
}

/// Nobody in the clip: that is said, and the clip stays whole instead of disappearing.
#[test]
fn a_clip_without_people_is_not_hidden() {
    // somebody (red) is there for pictures 0..20 only
    let path: Path = |i| (i < 20).then_some([60.0 + 4.0 * i as f64, 90.0, 24.0]);
    let world = || World::new(60, &[(path, RED), (|_| Some([250.0, 90.0, 30.0]), BLUE)]);
    let show = |s: &mut Session, from: i64, to: i64| {
        let mut p = (*s.project).clone();
        let (seq, id) = (s.state.active_sequence.unwrap(), s.state.selection[0]);
        let it = p.sequence_mut(seq).unwrap().find_item_mut(id).unwrap().1;
        (it.source_in, it.duration) = (rate().tick_of(from), rate().tick_of(to - from));
        s.project = Arc::new(p);
    };
    let (mut s, w, _) = session(world());
    // first the part without anybody
    show(&mut s, 30, 60);
    let plain = s.render_program_at(1.0, Tick::ZERO).unwrap();
    run(&mut s, "masks.selectPeople", json!({}));
    let sel = s.state.selected_mask.unwrap();
    let refused = |s: &mut Session| {
        let why = s.execute("masks.analyze", json!({"wait": true})).unwrap_err().to_string();
        assert!(why.contains("No people were found in this clip"), "{why}");
        assert_eq!(failure(s, sel).as_deref(), Some("No people were found in this clip."), "the panel says it too");
        assert_eq!(status(s, sel), Some(Status::NeedsAnalysis));
        assert_eq!(s.render_program_at(1.0, Tick::ZERO).unwrap().px, plain.px, "the clip is whole");
        assert_eq!(unready(s, &s.project.clone(), s.state.active_sequence.unwrap(), None).len(), 1, "an export would refuse");
    };
    refused(&mut s);
    // the part with somebody uses the same file of mattes, and finds them
    show(&mut s, 0, 25);
    run(&mut s, "masks.analyze", json!({"wait": true}));
    assert_eq!(status(&s, sel), Some(Status::Ready));
    assert!(wrong(&s, &w, 3, 3) < 0.02);
    // which does not make the other part a success
    show(&mut s, 30, 60);
    refused(&mut s);
    // the whole clip: where they are gone nothing shows, as before, and cutting it there changes nothing
    show(&mut s, 0, 60);
    run(&mut s, "masks.analyze", json!({"wait": true}));
    assert_eq!(status(&s, sel), Some(Status::Ready));
    assert!(wrong(&s, &w, 3, 3) < 0.02 && wrong(&s, &w, 40, 40) < 0.02);
    run(&mut s, "sequence.addEdit", json!({"frame": 30}));
    assert!(wrong(&s, &w, 40, 40) < 0.02);
    let late = s.active_sequence().unwrap().video_tracks[0].items[1].id;
    assert_eq!(status(&s, MaskSel { clip: late, ..sel }), Some(Status::Absent));
    // the one-step command asks for people that are not there: an error, and no mask is left
    let (mut s, _, clip) = session(World::new(20, &[(|_| Some([160.0, 90.0, 40.0]), BLUE)]));
    let why = s.execute("masks.removeBackground", json!({"subject": "people", "wait": true})).unwrap_err().to_string();
    assert!(why.contains("No people"), "{why}");
    assert!(!s.active_sequence().unwrap().find_item(clip).unwrap().1.has_opacity_masks());
}

#[test]
fn damaged_and_cut_short_files_are_not_trusted() {
    let dir = crate::media_test_util::tmp_dir("smart-mask-store");
    let path = dir.join("a.mattes");
    let truth: Vec<Vec<f32>> = (0..6).map(|i| World::new(9, &[(|i| Some([90.0 + 9.0 * i as f64, 70.0, 33.0]), RED)]).whole(0, i, 0.0)).collect();
    {
        let store = Arc::new(Store::create(&path, (W, H)).unwrap());
        let w = store.write().unwrap();
        assert!(store.write().is_none(), "one writer at a time");
        for (i, t) in truth.iter().enumerate() {
            let (a, b) = (rate().tick_of(i as i64), rate().tick_of(i as i64 + 1));
            w.add(a, b, &store::Packed::new(&matte_of(t)).unwrap(), None).unwrap();
        }
    }
    let bytes = std::fs::read(&path).unwrap();
    assert!(bytes.len() < W * H, "six mattes take less than one unpacked: {}", bytes.len());
    let store = Store::open(&path).unwrap();
    for (i, t) in truth.iter().enumerate() {
        let r = store.records(rate().tick_of(i as i64), rate().tick_of(i as i64) + Tick(1))[0];
        assert_eq!(store.raw(&r).unwrap().px, matte_of(t).px, "as it was put in");
    }
    // cut short in the last record: the others are still good, and it is simply missing
    std::fs::write(&path, &bytes[..bytes.len() - 5]).unwrap();
    let store = Store::open(&path).unwrap();
    assert_eq!(store.missing(Tick::ZERO, rate().tick_of(6)), vec![(rate().tick_of(5), rate().tick_of(6))]);
    // no change anywhere makes it answer with a wrong size, or fall over
    for k in (0..bytes.len()).step_by(37) {
        let mut b = bytes.clone();
        b[k] ^= 0x5a;
        std::fs::write(&path, &b).unwrap();
        if let Some(store) = Store::open(&path) {
            for i in 0..6 {
                if let Some(m) = store.matte(rate().tick_of(i)) {
                    assert_eq!((m.w, m.h, m.px.len()), (store.size().0, store.size().1, store.size().0 * store.size().1));
                }
            }
        }
    }
}
