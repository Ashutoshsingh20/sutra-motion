//! Finding footage by what is in it: what the picture shows, writing in the picture, what is said, names, markers and
//! notes. Everything runs on this computer.
//!
//! | command | does |
//! |---|---|
//! | `footage.analyze` / `footage.cancelAnalysis` | look through clips in the background; what is done is kept |
//! | `footage.search` | the moments that match some words, best first |
//! | `footage.findSimilar` | the moments that look like one picture |
//! | `footage.status` | how many clips were looked through |
//!
//! The host looks at one picture at a time ([`Viewer`]; the Mac app uses the system's Vision). A clip is sampled every
//! two seconds, long ones less often ([`MOST`]). What was seen is an [`Index`] in the media cache, found by the file's
//! content, so a moved or relinked file keeps it and a changed file does not.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, PoisonError};

use filmcraft_media::FrameRequest;
use filmcraft_project::{ItemId, ItemKind, Project};
use filmcraft_time::Tick;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::commands::{CommandSpec, NamedKeys, always, bad, bool_p, str_p, time_p, u64_p};
use crate::smart_mask::analyse::picture_of;
use crate::smart_mask::segment::Picture;
use crate::{EngineError, Result, Session};

/// The most pictures looked at in one clip.
const MOST: i64 = 900;
/// The usual time between two of them.
const EVERY: f64 = 2.0;
/// The longer side of a picture that is looked at, in pixels.
const SIDE: usize = 960;
/// Labels the viewer is less sure of than this are not kept.
const SURE: f32 = 0.12;
/// How alike two pictures must be to be offered as similar (1 = the same).
const ALIKE: f32 = 0.55;
/// Written into the files; other versions are made again.
const VERSION: u32 = 1;

/// What is in one picture.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Sight {
    /// Things and scenes in plain English with how sure the viewer is (0..1).
    pub labels: Vec<(String, f32)>,
    /// Lines of writing.
    pub text: Vec<String>,
    /// A description of the whole look: pictures that look alike have similar ones. Unit length.
    #[serde(skip)]
    pub print: Vec<f32>,
}

/// Something worth keeping in the picture: its middle and size as shares of the picture (from its top left), and how
/// much it matters.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Seen {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub weight: f64,
}

/// Looks at pictures, on this computer.
pub trait Viewer: Send + Sync {
    fn look(&self, picture: Picture) -> std::result::Result<Sight, String>;
    /// What a crop of the picture should keep: people first, else what catches the eye. Empty when nothing does.
    fn subjects(&self, picture: Picture) -> std::result::Result<Vec<Seen>, String> {
        let _ = picture;
        Ok(Vec::new())
    }
}

/// One sampled picture of a clip.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Moment {
    /// Media time.
    pub time: Tick,
    pub sight: Sight,
}

/// What was seen in one media file.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Index {
    pub version: u32,
    /// How long one moment stands for.
    pub step: Tick,
    pub moments: Vec<Moment>,
    /// Length of one print; the prints follow the header in the file, a signed byte for each number.
    prints: usize,
}

impl Index {
    fn to_bytes(&self) -> Option<Vec<u8>> {
        let mut out = serde_json::to_vec(self).ok()?;
        out.push(b'\n');
        for m in &self.moments {
            let mut print = m.sight.print.clone();
            print.resize(self.prints, 0.0);
            out.extend(print.iter().map(|v| (v.clamp(-1.0, 1.0) * 127.0).round() as i8 as u8));
        }
        Some(out)
    }

    fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let end = bytes.iter().position(|b| *b == b'\n')?;
        let (head, prints) = (bytes.get(..end)?, bytes.get(end + 1..)?);
        let mut x: Index = serde_json::from_slice(head).ok()?;
        if x.version != VERSION || x.prints > 4096 || x.moments.len() > MOST as usize + 1 || prints.len() != x.prints * x.moments.len() {
            return None;
        }
        if x.prints > 0 {
            for (m, print) in x.moments.iter_mut().zip(prints.chunks_exact(x.prints)) {
                m.sight.print = unit(print.iter().map(|b| f32::from(*b as i8)).collect());
            }
        }
        Some(x)
    }
}

/// `v` at length one (all zeros stay).
fn unit(mut v: Vec<f32>) -> Vec<f32> {
    let length = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if length > 0.0 && length.is_finite() {
        v.iter_mut().for_each(|x| *x /= length);
    }
    v
}

/// The indexes read or made in this session, by key. `None`: there is no file.
type Known = Arc<Mutex<HashMap<String, Option<Arc<Index>>>>>;

/// What the session keeps for searching footage.
#[derive(Default)]
pub struct MediaSearch {
    /// The host's viewer; without one clips cannot be looked through, but what was seen before is searched.
    pub viewer: Option<Arc<dyn Viewer>>,
    known: Known,
    /// The running analysis.
    job: Option<u64>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

// -------------------------------------------------------------------------------------- indexes

/// The key of an item's media: its content, or its description for generated media.
fn key(project: &Project, item: ItemId) -> Option<String> {
    filmcraft_render::matte::media_key(project, item, &format!("content-index {VERSION}"))
}

fn folder(s: &Session) -> Option<PathBuf> {
    s.media_cache_dir().or_else(|| (!cfg!(target_arch = "wasm32")).then(crate::private_temp_dir)?.ok()).map(|d| d.join("Content Index"))
}

/// The index of `key`, read from disk the first time it is asked for.
fn index(known: &Known, folder: Option<&Path>, key: &str) -> Option<Arc<Index>> {
    if let Some(found) = lock(known).get(key) {
        return found.clone();
    }
    let read = folder.and_then(|d| std::fs::read(d.join(format!("{key}.index"))).ok()).and_then(|b| Index::from_bytes(&b)).map(Arc::new);
    lock(known).insert(key.to_string(), read.clone());
    read
}

/// The project's clips with a picture, in the order of their ids; `None` as key: not a file that can be looked through.
fn clips(s: &Session) -> Vec<(ItemId, String)> {
    s.project.items.keys().filter_map(|id| key(&s.project, *id).map(|k| (*id, k))).collect()
}

/// (clips with a picture, of them looked through).
pub fn coverage(s: &Session) -> (usize, usize) {
    let folder = folder(s);
    let clips = clips(s);
    let done = clips.iter().filter(|(_, k)| index(&s.media_search.known, folder.as_deref(), k).is_some()).count();
    (clips.len(), done)
}

/// The running analysis and how far it is (0..1).
pub fn running(s: &Session) -> Option<(u64, f32)> {
    let job = s.jobs.iter().find(|j| Some(j.id) == s.media_search.job)?;
    (!job.progress.finished.load(Ordering::Acquire)).then(|| {
        let (done, total) = (job.progress.done.load(Ordering::Relaxed), job.progress.total.load(Ordering::Relaxed));
        (job.id, if total == 0 { 0.0 } else { (done as f32 / total as f32).min(1.0) })
    })
}

/// The times looked at in a clip this long, and how long each stands for.
fn samples(duration: Tick, still: bool) -> (Vec<Tick>, Tick) {
    if still || duration.0 <= 0 {
        return (vec![Tick::ZERO], duration.max(Tick(1)));
    }
    let step = Tick::from_seconds_f64(EVERY).max(Tick(duration.0 / MOST + 1));
    // the middle of each stretch: its ends are where cuts and fades are
    let count = (duration.0 / step.0).max(1);
    ((0..count).map(|n| Tick((step.0 * n + step.0 / 2).min(duration.0 - 1))).collect(), step)
}

fn analyze(s: &mut Session, p: &Value) -> Result<Value> {
    const ID: &str = "footage.analyze";
    if running(s).is_some() {
        return Err(bad(ID, "clips are being looked through already"));
    }
    let viewer = s.media_search.viewer.clone().ok_or_else(|| bad(ID, "looking through clips needs the Mac app"))?;
    let folder = folder(s).ok_or_else(|| EngineError::Other("there is no folder to keep the results in".into()))?;
    let wanted: Option<HashSet<u64>> = p.get("items").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_u64).collect());
    let again = bool_p(p, "again").unwrap_or(false);
    let mut seen = HashSet::new();
    let mut tasks = Vec::new();
    for (item, key) in clips(s) {
        if wanted.as_ref().is_some_and(|w| !w.contains(&item.0)) || !seen.insert(key.clone()) {
            continue;
        }
        if !again && index(&s.media_search.known, Some(&folder), &key).is_some() {
            continue;
        }
        // an offline clip has nothing to look at; it is found again once it is relinked
        if s.project.item(item).is_some_and(|i| matches!(&i.kind, ItemKind::Media(m) if m.offline)) {
            continue;
        }
        if let Some(source) = s.source(item) {
            tasks.push((key, source));
        }
    }
    if tasks.is_empty() {
        return Ok(json!({"job": null, "clips": 0}));
    }
    let clips = tasks.len();
    let id = s.next_job_id();
    let job = crate::Job::new(id, format!("Looking through {clips} clip{}", if clips == 1 { "" } else { "s" }), crate::JobKind::Other);
    let (prog, result, known) = (job.progress.clone(), job.result.clone(), s.media_search.known.clone());
    let run = {
        let (prog, result) = (prog.clone(), result.clone());
        move || {
            let t0 = web_time::Instant::now();
            let r = look_through(&tasks, &*viewer, &folder, &known, &prog);
            let seconds = t0.elapsed().as_secs_f64();
            if let Err(e) = &r {
                *lock(&prog.status) = e.clone();
                *lock(&prog.error) = Some(e.clone());
            }
            let r =
                r.map(|pictures| filmcraft_export::Report { frames: pictures, seconds, render_fps: pictures as f64 / seconds.max(1e-6), ..Default::default() });
            *lock(&result) = Some(r);
            prog.finished.store(true, Ordering::Release);
        }
    };
    let run = crate::export_tools::guard_job(prog, result.clone(), run);
    s.jobs.push(job);
    s.media_search.job = Some(id);
    if bool_p(p, "wait").unwrap_or(false) || cfg!(target_arch = "wasm32") {
        run();
        if let Some(Err(e)) = lock(&result).clone() {
            return Err(EngineError::Other(e));
        }
    } else {
        crate::export_tools::spawn_job(s, id, "content-analysis", run)?;
    }
    Ok(json!({"job": id, "clips": clips}))
}

/// Look at the pictures of every clip and keep what was seen. A clip that cannot be read is left out and named at the
/// end; the others are done.
fn look_through(
    tasks: &[(String, filmcraft_media::SharedSource)],
    viewer: &dyn Viewer,
    folder: &Path,
    known: &Known,
    progress: &filmcraft_export::Progress,
) -> std::result::Result<u64, String> {
    let plans: Vec<_> = tasks
        .iter()
        .map(|(key, source)| {
            let info = source.info();
            (key, source, samples(info.duration, info.kind == filmcraft_media::MediaKind::Still))
        })
        .collect();
    progress.total.store(plans.iter().map(|(_, _, (times, _))| times.len() as u64).sum(), Ordering::Relaxed);
    std::fs::create_dir_all(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    let (mut pictures, mut failed, mut why) = (0, 0, String::new());
    for (key, source, (times, step)) in plans {
        match look_at_clip(&**source, viewer, &times, step, progress) {
            Ok(Some(index)) => {
                pictures += index.moments.len() as u64;
                let path = folder.join(format!("{key}.index"));
                let part = folder.join(format!("{key}.part"));
                let bytes = index.to_bytes().ok_or("what was seen could not be written")?;
                std::fs::write(&part, bytes).and_then(|()| std::fs::rename(&part, &path)).map_err(|e| format!("{}: {e}", path.display()))?;
                lock(known).insert(key.clone(), Some(Arc::new(index)));
            }
            Ok(None) => return Ok(pictures),
            Err(e) => {
                failed += 1;
                why = e;
            }
        }
    }
    if failed > 0 && failed == tasks.len() {
        return Err(why);
    }
    if failed > 0 {
        *lock(&progress.status) = format!("{failed} of {} clips could not be read: {why}", tasks.len());
    }
    Ok(pictures)
}

/// `None` when it was stopped.
fn look_at_clip(
    source: &dyn filmcraft_media::MediaSource,
    viewer: &dyn Viewer,
    times: &[Tick],
    step: Tick,
    progress: &filmcraft_export::Progress,
) -> std::result::Result<Option<Index>, String> {
    let mut index = Index { version: VERSION, step, ..Default::default() };
    let mut last_error = None;
    for time in times {
        if progress.cancel.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let seen = source.video_frame(FrameRequest { time: *time, scale: 0.5 }).map_err(|e| e.to_string()).and_then(|frame| {
            let long = frame.width.max(frame.height).max(1) as usize;
            let size = |n: u32| (n as usize * SIDE.min(long) / long).max(16);
            let (w, h) = (size(frame.width), size(frame.height));
            let rgba = picture_of(&frame, (w, h)).ok_or("the picture could not be read")?;
            viewer.look(Picture { w, h, rgba: &rgba })
        });
        match seen {
            Ok(mut sight) => {
                sight.labels.retain(|(_, sure)| *sure >= SURE);
                sight.labels.truncate(24);
                sight.text.truncate(24);
                sight.print = unit(std::mem::take(&mut sight.print));
                index.prints = index.prints.max(sight.print.len());
                index.moments.push(Moment { time: *time, sight });
            }
            Err(e) => last_error = Some(e),
        }
        progress.done.fetch_add(1, Ordering::Relaxed);
    }
    match last_error {
        Some(e) if index.moments.is_empty() => Err(e),
        _ => Ok(Some(index)),
    }
}

fn cancel(s: &mut Session, _: &Value) -> Result<Value> {
    let (job, _) = running(s).ok_or_else(|| bad("footage.cancelAnalysis", "no clips are being looked through"))?;
    if let Some(j) = s.jobs.iter().find(|j| j.id == job) {
        j.progress.cancel.store(true, Ordering::Relaxed);
    }
    Ok(json!({"job": job}))
}

// --------------------------------------------------------------------------------------- search

/// Where a match was found.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    Name,
    Spoken,
    Visual,
    Text,
    Marker,
    Note,
}

impl Kind {
    pub const ALL: [Kind; 6] = [Kind::Name, Kind::Spoken, Kind::Visual, Kind::Text, Kind::Marker, Kind::Note];
    pub fn id(self) -> &'static str {
        match self {
            Kind::Name => "name",
            Kind::Spoken => "spoken",
            Kind::Visual => "visual",
            Kind::Text => "text",
            Kind::Marker => "marker",
            Kind::Note => "note",
        }
    }
}

/// A stretch of a clip that matches.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Hit {
    pub item: u64,
    pub name: String,
    pub kind: Kind,
    /// Media time.
    pub start: Tick,
    pub end: Tick,
    pub score: f32,
    /// What matched: the label, the line, the words around it.
    pub matched: String,
}

/// Lower-case words of `text`, without punctuation.
fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase).collect()
}

/// Whether `word` of a text answers `asked`: the same word, its plural, or a longer word that starts with it.
fn answers(word: &str, asked: &str) -> bool {
    word == asked
        || (asked.chars().count() >= 3 && word.starts_with(asked))
        || (word.chars().count() >= 3 && [&format!("{word}s"), &format!("{word}es")].contains(&&asked.to_string()))
}

/// The share of the asked words that `text` answers.
fn covers(text: &[String], asked: &[String]) -> f32 {
    let met = asked.iter().filter(|a| text.iter().any(|w| answers(w, a))).count();
    met as f32 / asked.len().max(1) as f32
}

/// The hits for `query` among `items` (`None`: all), best first.
pub fn find(s: &Session, query: &str, kinds: &[Kind], items: Option<&HashSet<u64>>, limit: usize) -> Vec<Hit> {
    let asked = words(query);
    if asked.is_empty() {
        return Vec::new();
    }
    let wants = |k: Kind| kinds.contains(&k);
    let folder = folder(s);
    let mut hits = Vec::new();
    for (id, item) in &s.project.items {
        if items.is_some_and(|w| !w.contains(&id.0)) {
            continue;
        }
        let end = match &item.kind {
            ItemKind::Media(m) => m.info.duration,
            ItemKind::Sequence(q) => q.duration(),
            ItemKind::Subclip { range, .. } => range.duration,
            _ => continue,
        };
        let hit = |kind, start, end, score, matched: String| Hit { item: id.0, name: item.name.clone(), kind, start, end, score, matched };
        if wants(Kind::Name) && covers(&words(&item.name), &asked) == 1.0 {
            hits.push(hit(Kind::Name, Tick::ZERO, end, 1.0, item.name.clone()));
        }
        if wants(Kind::Note) {
            for (field, text) in &item.metadata {
                if covers(&words(text), &asked) == 1.0 {
                    hits.push(hit(Kind::Note, Tick::ZERO, end, 0.85, format!("{field}: {text}")));
                }
            }
        }
        let ItemKind::Media(media) = &item.kind else { continue };
        if wants(Kind::Marker) {
            for m in &media.markers {
                if covers(&words(&format!("{} {}", m.name, m.comment)), &asked) == 1.0 {
                    let text = if m.comment.is_empty() { m.name.clone() } else { format!("{} {}", m.name, m.comment) };
                    hits.push(hit(Kind::Marker, m.start, m.start + m.duration.max(Tick::from_seconds_f64(1.0)), 0.95, text.trim().to_string()));
                }
            }
        }
        if wants(Kind::Spoken)
            && let Some(t) = s.project.transcripts.get(id)
        {
            spoken(&t.words, &asked).into_iter().for_each(|(a, b, text)| hits.push(hit(Kind::Spoken, a, b, 0.95, text)));
        }
        if !wants(Kind::Visual) && !wants(Kind::Text) {
            continue;
        }
        let Some(index) = key(&s.project, *id).and_then(|k| index(&s.media_search.known, folder.as_deref(), &k)) else { continue };
        for kind in [Kind::Visual, Kind::Text].into_iter().filter(|k| wants(*k)) {
            for (a, b, score, text) in stretches(&index, |sight| seen(sight, kind, &asked)) {
                hits.push(hit(kind, a, b.min(end), score, text));
            }
        }
    }
    hits.sort_by(|a, b| b.score.total_cmp(&a.score).then(a.kind.cmp(&b.kind)).then(a.item.cmp(&b.item)).then(a.start.cmp(&b.start)));
    hits.truncate(limit);
    hits
}

/// Places where the asked words are said one after another, with a few words around them.
fn spoken(said: &[filmcraft_project::transcript::Word], asked: &[String]) -> Vec<(Tick, Tick, String)> {
    const AROUND: usize = 4;
    let plain: Vec<String> = said.iter().map(|w| words(&w.text).join("")).collect();
    let mut out: Vec<(Tick, Tick, String)> = Vec::new();
    for i in 0..plain.len() {
        let run = plain.get(i..i + asked.len()).unwrap_or_default();
        if run.len() == asked.len() && run.iter().zip(asked).all(|(w, a)| answers(w, a)) {
            let (Some(first), Some(last)) = (said.get(i), said.get(i + asked.len() - 1)) else { continue };
            let text: Vec<&str> = said.iter().take(i + asked.len() + AROUND).skip(i.saturating_sub(AROUND)).map(|w| w.text.as_str()).collect();
            out.push((first.start, last.end, text.join(" ")));
        }
    }
    out
}

/// How well one picture answers, and with what.
fn seen(sight: &Sight, kind: Kind, asked: &[String]) -> Option<(f32, String)> {
    if kind == Kind::Text {
        let line = sight.text.iter().find(|line| covers(&words(line), asked) == 1.0)?;
        return Some((0.9, line.clone()));
    }
    // every asked word must be something in the picture; the least sure one decides
    let mut least = 1.0f32;
    let mut names: Vec<&str> = Vec::new();
    for a in asked {
        let (label, sure) = sight.labels.iter().filter(|(label, _)| words(label).iter().any(|w| answers(w, a))).max_by(|x, y| x.1.total_cmp(&y.1))?;
        least = least.min(*sure);
        if !names.contains(&label.as_str()) {
            names.push(label);
        }
    }
    Some((least * 0.9, names.join(", ")))
}

/// Neighbouring moments that answer, joined: start, end, best score, what matched there.
fn stretches(index: &Index, answer: impl Fn(&Sight) -> Option<(f32, String)>) -> Vec<(Tick, Tick, f32, String)> {
    let mut out: Vec<(Tick, Tick, f32, String)> = Vec::new();
    for m in &index.moments {
        let Some((score, text)) = answer(&m.sight) else { continue };
        let start = Tick((m.time.0 - index.step.0 / 2).max(0));
        let end = Tick(m.time.0 + index.step.0 / 2);
        match out.last_mut() {
            Some(last) if start <= last.1 + Tick(index.step.0 / 4) => {
                last.1 = end;
                if score > last.2 {
                    (last.2, last.3) = (score, text);
                }
            }
            _ => out.push((start, end, score, text)),
        }
    }
    out
}

fn limit(p: &Value) -> usize {
    u64_p(p, "limit").map_or(200, |n| n.clamp(1, 2000) as usize)
}

fn search(s: &mut Session, p: &Value) -> Result<Value> {
    const ID: &str = "footage.search";
    let query = str_p(p, "query").ok_or_else(|| bad(ID, "need `query`"))?;
    let kinds: Vec<Kind> = match p.get("kinds").and_then(Value::as_array) {
        Some(a) => a
            .iter()
            .map(|v| Kind::ALL.into_iter().find(|k| v.as_str() == Some(k.id())).ok_or_else(|| bad(ID, format!("unknown kind {v}"))))
            .collect::<Result<_>>()?,
        None => Kind::ALL.to_vec(),
    };
    let items: Option<HashSet<u64>> = p.get("items").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_u64).collect());
    let hits = find(s, query, &kinds, items.as_ref(), limit(p));
    let (clips, done) = coverage(s);
    Ok(json!({"hits": hits, "clips": clips, "analyzed": done}))
}

/// The moments that look like the picture of `item` at `time`, best first; the clip's own neighbouring moments are left out.
pub fn similar(s: &Session, item: ItemId, time: Tick, most: usize) -> Result<Vec<Hit>> {
    const ID: &str = "footage.findSimilar";
    let viewer = s.media_search.viewer.clone().ok_or_else(|| bad(ID, "looking at pictures needs the Mac app"))?;
    let source = s.source(item).ok_or_else(|| bad(ID, "the clip has no media"))?;
    let still = source.info().kind == filmcraft_media::MediaKind::Still;
    let none = filmcraft_export::Progress::default();
    let one = look_at_clip(&*source, &*viewer, &[time], Tick(1), &none).map_err(EngineError::Other)?;
    let print = one.and_then(|i| i.moments.into_iter().next()).map(|m| m.sight.print).filter(|p| !p.is_empty());
    let print = print.ok_or_else(|| EngineError::Other("the picture could not be described".into()))?;
    let folder = folder(s);
    let own = key(&s.project, item);
    let mut hits = Vec::new();
    for (id, k) in clips(s) {
        let Some(index) = index(&s.media_search.known, folder.as_deref(), &k) else { continue };
        let itself = own.as_ref() == Some(&k);
        if itself && still {
            continue;
        }
        let Some(name) = s.project.item(id).map(|i| i.name.clone()) else { continue };
        let near = |t: Tick| itself && (t.0 - time.0).abs() <= index.step.0;
        let moments: Vec<Moment> = index.moments.iter().filter(|m| !near(m.time) && m.sight.print.len() == print.len()).cloned().collect();
        let among = Index { moments, ..(*index).clone() };
        for (start, end, score, _) in stretches(&among, |sight| {
            let alike: f32 = sight.print.iter().zip(&print).map(|(a, b)| a * b).sum();
            (alike >= ALIKE).then(|| (alike, String::new()))
        }) {
            hits.push(Hit { item: id.0, name: name.clone(), kind: Kind::Visual, start, end, score, matched: format!("{:.0} % alike", score * 100.0) });
        }
    }
    hits.sort_by(|a, b| b.score.total_cmp(&a.score).then(a.item.cmp(&b.item)).then(a.start.cmp(&b.start)));
    hits.truncate(most);
    Ok(hits)
}

fn find_similar(s: &mut Session, p: &Value) -> Result<Value> {
    const ID: &str = "footage.findSimilar";
    let item = u64_p(p, "item").map(ItemId).or(s.state.source_item).ok_or_else(|| bad(ID, "need `item`, or a clip in the Source monitor"))?;
    let time = time_p(s, p, "").unwrap_or(s.state.source_playhead);
    Ok(json!({"hits": similar(s, item, time, limit(p))?}))
}

fn status(s: &mut Session, _: &Value) -> Result<Value> {
    let (clips, done) = coverage(s);
    let job = running(s).map(|(job, progress)| json!({"job": job, "progress": progress}));
    Ok(json!({"available": s.media_search.viewer.is_some(), "clips": clips, "analyzed": done, "running": job}))
}

pub(crate) fn commands() -> Vec<CommandSpec> {
    type Enabled = fn(&Session) -> std::result::Result<(), String>;
    type Run = fn(&mut Session, &Value) -> Result<Value>;
    let spec = |id, label, params, enabled: Enabled, journal, run: Run| CommandSpec {
        id,
        label,
        menu: &[],
        shortcut: None,
        params,
        enabled,
        run,
        journal,
        named: NamedKeys::NONE,
    };
    let can_look: Enabled = |s| if s.media_search.viewer.is_some() { Ok(()) } else { Err("looking through clips needs the Mac app".into()) };
    vec![
        spec("footage.analyze", "Look Through Clips", r#"{"items":[id]?,"again":bool?,"wait":bool?}"#, can_look, true, analyze),
        spec(
            "footage.cancelAnalysis",
            "Stop Looking Through Clips",
            "{}",
            |s| running(s).map(|_| ()).ok_or_else(|| "no clips are being looked through".into()),
            true,
            cancel,
        ),
        spec(
            "footage.search",
            "Search Footage",
            r#"{"query":str,"kinds":["name|spoken|visual|text|marker|note"]?,"items":[id]?,"limit":n=200?} (visual words are English)"#,
            always,
            false,
            search,
        ),
        spec(
            "footage.findSimilar",
            "Find Similar Shots",
            r#"{"item":id?,"time":ticks?,"limit":n=200?} (default: the Source monitor's picture)"#,
            can_look,
            false,
            find_similar,
        ),
        spec("footage.status", "Footage Search Status", "{}", always, false, status),
    ]
}
