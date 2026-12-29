//! Subject masks: the user points at an object in a clip, or asks for its people, and the app cuts
//! them out of the whole clip, on this computer.
//!
//! | command | does |
//! |---|---|
//! | `masks.pickSubject` | point at an object: adds a mask of it, or corrects one that exists |
//! | `masks.selectPeople` | adds a mask of every person in the clip |
//! | `masks.analyze` / `masks.cancelAnalysis` | cut the subject out of the clip in the background; stopping keeps what is done |
//! | `masks.removeBackground` | the common case in one step: subject, Opacity mask, analysis |
//! | `masks.uncertain` | the stretches to look at, with the time to go to and why |
//! | `masks.subjectSupport` | what this computer can do, and the reason when it cannot |
//!
//! | module | what |
//! |---|---|
//! | [`segment`] | the host's part: things and people in one picture ([`Segmenter`]) |
//! | [`follow`] | which of the things the subject is, from picture to picture |
//! | [`layers`] | keeping it apart from something it was found as one piece with |
//! | [`store`] | the mattes on disk, and the steadied one of a picture |
//! | [`analyse`] | the background job that fills the store |
//!
//! The mask in the project ([`SubjectMask`]) holds only what was asked for. Its mattes are found by
//! a key made from that and from the media file ([`matte::key`]), so undoing a pick brings its
//! mattes back, and another file never gets them. [`sync`] opens the files the project needs and
//! notices when they are gone; a mask without mattes is left out of the picture and says "needs
//! analysis" ([`status`]), and an export says so before it starts ([`unready`]).

pub mod analyse;
pub mod follow;
pub mod layers;
pub mod segment;
pub mod store;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Weak};

use filmcraft_geom::Vec2;
use filmcraft_project::mask::MAX_PICKS;
use filmcraft_project::{ClipId, ItemId, ItemKind, Mask, MaskMode, Project, SubjectKind, SubjectMask, SubjectPick, TrackItem};
use filmcraft_render::matte::{self, Matte};
use filmcraft_time::Tick;
use serde::Serialize;
use serde_json::{Value, json};

use crate::commands::{CommandSpec, NamedKeys, always, bad, bool_p, has_seq, str_p, time_p, u64_p};
use crate::masks::{MaskSel, effect_index, target_clip};
use crate::{EngineError, Result, Session};
use analyse::{Point, Task, matte_size, picture_of};
use follow::Doubt;
use segment::{Picture, Segmenter, Support};
use store::Store;

/// Everything the session keeps about subject masks. None of it is saved with the project.
#[derive(Default)]
pub struct Subjects {
    /// The host's segmenter; without one no analysis can be made, but mattes that exist are used.
    pub segmenter: Option<Arc<dyn Segmenter>>,
    /// The media cache, for a host that keeps no preferences of its own ([`use_cache_of`]).
    cache: Option<PathBuf>,
    support: Option<Support>,
    checking: Option<Receiver<Support>>,
    stores: HashMap<String, Arc<Store>>,
    /// What the pictures were last drawn with: each key and the state of its mattes.
    shown: HashMap<String, Option<u64>>,
    seen: Weak<Project>,
    looked: Option<web_time::Instant>,
    jobs: Vec<Pending>,
    /// Why the last analysis of a subject failed.
    failed: HashMap<String, String>,
    looks: Vec<Look>,
    /// The outline of what was pointed at last.
    pub outline: Option<Outline>,
    /// The outline drawn last: of which mattes, in which state, and at what time.
    drawn: Option<((String, u64, Tick), Arc<Outline>)>,
}

/// A running analysis.
struct Pending {
    job: u64,
    key: String,
    epoch: u64,
}

/// The outline of a subject in one picture of a clip.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Outline {
    pub clip: ClipId,
    /// The media time of the picture.
    pub time: Tick,
    /// Closed lines in clip pixels.
    pub lines: Vec<Vec<[f32; 2]>>,
}

/// A picture being looked at for `masks.pickSubject` and `masks.removeBackground`.
struct Look {
    want: Want,
    epoch: u64,
    answer: Receiver<std::result::Result<Looked, String>>,
}

/// What to do with what is found.
#[derive(Clone)]
struct Want {
    clip: ClipId,
    effect: Value,
    /// The mask to correct; `None` adds one.
    mask: Option<usize>,
    time: Tick,
    /// Go on with the analysis, in the same undo step.
    analyze: bool,
    invert: bool,
    label: &'static str,
}

/// What was found in a picture.
struct Looked {
    kind: SubjectKind,
    /// Where in the picture to point, as fractions of its size.
    at: (f64, f64),
    lines: Vec<Vec<[f32; 2]>>,
}

fn spec(
    id: &'static str,
    label: &'static str,
    params: &'static str,
    enabled: fn(&Session) -> std::result::Result<(), String>,
    journal: bool,
    run: fn(&mut Session, &Value) -> Result<Value>,
) -> CommandSpec {
    CommandSpec { id, label, menu: &[], shortcut: None, params, enabled, run, journal, named: NamedKeys::NONE }
}

pub(crate) fn commands() -> Vec<CommandSpec> {
    vec![
        spec(
            "masks.pickSubject",
            "Select Object",
            r#"{"clip":id?,"effect":index|id?="opacity","mask":n?,"at":[x,y],"time":ticks?,"wait":bool?}"#,
            can_analyze,
            true,
            pick,
        ),
        spec("masks.selectPeople", "Select People", r#"{"clip":id?,"effect":index|id?="opacity"}"#, can_analyze, true, people),
        spec("masks.analyze", "Analyze Subject", r#"{"clip":id?,"effect":index|id?,"mask":n?,"wait":bool?}"#, can_analyze, true, analyze),
        spec("masks.cancelAnalysis", "Stop Analyzing Subject", r#"{"clip":id?,"effect":index|id?,"mask":n?}"#, has_seq, true, cancel),
        CommandSpec {
            menu: &["Clip", "Video Options"],
            ..spec(
                "masks.removeBackground",
                "Remove Background",
                r#"{"clip":id?,"at":[x,y]?,"subject":"auto|object|people"?="auto","time":ticks?,"wait":bool?}"#,
                can_analyze,
                true,
                remove_background,
            )
        },
        spec("masks.uncertain", "List Uncertain Ranges", r#"{"clip":id?,"effect":index|id?,"mask":n?}"#, has_seq, false, uncertain),
        spec("masks.subjectSupport", "Subject Mask Support", "{}", always, false, support),
    ]
}

fn can_analyze(s: &Session) -> std::result::Result<(), String> {
    has_seq(s)?;
    if s.subjects.segmenter.is_none() {
        return Err("subject masks need the Mac app".into());
    }
    match &s.subjects.support {
        Some(Support { objects: Err(why), people: Err(_) }) => Err(why.clone()),
        _ => Ok(()),
    }
}

// --------------------------------------------------------------------------------------- lookup

/// The clip, effect and mask a command names, or the selected ones.
fn addressed(s: &Session, p: &Value, id: &str) -> Result<MaskSel> {
    let clip = target_clip(s, p)?;
    let it = s.active_sequence().and_then(|q| q.find_item(clip)).map(|(_, it)| it).ok_or_else(|| bad(id, "no such clip"))?;
    let sel = s.state.selected_mask;
    let effect = effect_index(&it.effects, p.get("effect"), sel, clip).ok_or_else(|| bad(id, "no such effect on clip"))?;
    let masks = &it.effects[effect].masks;
    let mask = u64_p(p, "mask")
        .and_then(|m| usize::try_from(m).ok())
        .or(sel.filter(|x| x.clip == clip && x.effect == effect).map(|x| x.mask))
        .or_else(|| masks.iter().position(|m| m.subject.is_some()))
        .ok_or_else(|| bad(id, "the clip has no subject mask"))?;
    if masks.get(mask).is_none_or(|m| m.subject.is_none()) {
        return Err(bad(id, "that mask is not a subject mask"));
    }
    Ok(MaskSel { clip, effect, mask })
}

fn find(s: &Session, at: MaskSel) -> Option<(&TrackItem, &Mask, &SubjectMask)> {
    let (_, it) = s.active_sequence()?.find_item(at.clip)?;
    let m = it.effects.get(at.effect)?.masks.get(at.mask)?;
    Some((it, m, m.subject.as_ref()?))
}

/// Why a clip cannot have a subject mask on this effect.
fn refusal(s: &Session, it: &TrackItem, effect: usize) -> Option<&'static str> {
    let media = s.project.item(it.item).is_some_and(|i| matches!(i.kind, ItemKind::Media(_) | ItemKind::Subclip { .. }));
    if !media {
        return Some("subject masks work on video clips and pictures; open the nested sequence and use one on the clip inside it");
    }
    let scene = it.effects.iter().position(filmcraft_project::effect::device::is_scene);
    let own = it.effects.get(effect);
    let after = scene.is_some_and(|i| own.is_some_and(|e| e.effect == "opacity") || i <= effect);
    after.then_some("this clip is shown on a 3D device, where its subject cannot be masked; nest the clip first, or put the mask on an effect above the device")
}

/// The media time the clip uses: from its first picture to its last.
pub fn used(it: &TrackItem) -> (Tick, Tick) {
    let (a, b) = (it.source_time_at(it.start), it.source_time_at(it.end() - Tick(1)));
    (a.min(b), a.max(b) + Tick(1))
}

/// Keep mattes where the app with this data folder keeps them, so that what one of the two
/// analysed the other finds. For the command line, which has no media cache of its own.
pub fn use_cache_of(s: &mut Session, data_dir: &std::path::Path) {
    let prefs = crate::autosave::Preferences::load(&data_dir.join("preferences.json"));
    s.subjects.cache = crate::settings::media_cache_dir(&prefs.media_cache, Some(data_dir));
}

fn cache_dir(s: &Session) -> Option<PathBuf> {
    // a session without a data folder (tests) keeps them while it runs
    s.media_cache_dir().or_else(|| s.subjects.cache.clone()).or_else(|| (!cfg!(target_arch = "wasm32")).then(crate::private_temp_dir)?.ok())
}

/// The mattes a mask of this clip has.
fn store_of(s: &Session, it: &TrackItem, subject: &SubjectMask) -> Option<Arc<Store>> {
    s.subjects.stores.get(&matte::key(&s.project, it.item, subject)?).cloned()
}

// --------------------------------------------------------------------------------------- status

/// How far a subject mask is.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", tag = "state")]
pub enum Status {
    /// It works: every picture of the clip has its matte.
    Ready,
    /// It works, but the subject is in none of this clip's pictures, so none of the clip shows: a
    /// part cut off a longer clip that has it.
    Absent,
    /// Not (or no longer) analysed: the mask is left out until it is.
    NeedsAnalysis,
    /// Some pictures of the clip have no matte; there the mask is left out.
    #[serde(rename_all = "camelCase")]
    Partly {
        missing_seconds: f64,
    },
    Analyzing {
        job: u64,
        progress: f32,
    },
    /// It cannot work where it is.
    Unusable {
        reason: String,
    },
}

pub fn status(s: &Session, at: MaskSel) -> Option<Status> {
    let (it, _, subject) = find(s, at)?;
    if let Some(why) = refusal(s, it, at.effect) {
        return Some(Status::Unusable { reason: why.into() });
    }
    let key = matte::key(&s.project, it.item, subject)?;
    if let Some(job) = s.subjects.jobs.iter().find(|j| j.key == key).and_then(|p| s.jobs.iter().find(|j| j.id == p.job))
        && !job.progress.finished.load(Ordering::Relaxed)
    {
        return Some(Status::Analyzing { job: job.id, progress: job.progress.fraction() });
    }
    Some(state_of(s, it, subject))
}

fn state_of(s: &Session, it: &TrackItem, subject: &SubjectMask) -> Status {
    let Some(store) = store_of(s, it, subject) else { return Status::NeedsAnalysis };
    let (a, b) = used(it);
    let missing: i64 = store.missing(a, b).iter().map(|(a, b)| (*b - *a).0).sum();
    match missing {
        0 if store.records(a, b).iter().all(|r| r.middle.is_none()) => Status::Absent,
        0 => Status::Ready,
        n if n >= (b - a).0 => Status::NeedsAnalysis,
        n => Status::Partly { missing_seconds: Tick(n).seconds() },
    }
}

/// Why the last analysis of a mask's subject failed, until another is started.
pub fn failure(s: &Session, at: MaskSel) -> Option<String> {
    let (it, _, subject) = find(s, at)?;
    s.subjects.failed.get(&matte::key(&s.project, it.item, subject)?).cloned()
}

/// A stretch of a clip where the subject should be looked at.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Range {
    /// Sequence time of the first picture, and of the end of the last.
    pub start: Tick,
    pub end: Tick,
    pub why: Doubt,
}

/// The stretches of the clip where the subject was not surely found, in time order.
pub fn doubts(s: &Session, at: MaskSel) -> Vec<Range> {
    let Some((it, _, subject)) = find(s, at) else { return Vec::new() };
    let Some(store) = store_of(s, it, subject) else { return Vec::new() };
    let (a, b) = used(it);
    if store.records(a, b).iter().all(|r| r.doubt.is_none()) {
        return Vec::new();
    }
    // asked for by the sequence's own frames, so speed changes, ramps and holds need no inverse
    let rate = s.sequence_rate();
    let mut out: Vec<Range> = Vec::new();
    let mut f = rate.frame_at(it.start);
    while rate.tick_of(f) < it.end() {
        let (t, next) = (rate.tick_of(f).max(it.start), rate.tick_of(f + 1).min(it.end()));
        let m = it.source_time_at(t);
        if let Some(why) = store.records(m, m + Tick(1)).first().and_then(|r| r.doubt) {
            match out.last_mut() {
                Some(r) if r.end >= t && r.why == why => r.end = next,
                _ => out.push(Range { start: t, end: next, why }),
            }
        }
        f += 1;
    }
    out
}

/// Masks between `range` of the sequence that would be left out of the picture for want of an
/// analysis: the clip's name and how the mask is.
pub fn unready(s: &Session, project: &Project, seq: ItemId, range: Option<filmcraft_time::TimeRange>) -> Vec<(String, Status)> {
    let mut out = Vec::new();
    collect_unready(s, project, seq, range, 0, &mut out);
    out
}

fn collect_unready(s: &Session, project: &Project, seq: ItemId, range: Option<filmcraft_time::TimeRange>, depth: u32, out: &mut Vec<(String, Status)>) {
    let Some(q) = project.sequence(seq).filter(|_| depth <= filmcraft_render::MAX_NEST_DEPTH) else { return };
    for tr in q.video_tracks.iter().filter(|t| t.enabled) {
        for it in tr.items.iter().filter(|i| i.enabled && range.is_none_or(|r| i.start < r.end() && i.end() > r.start)) {
            if project.sequence(it.item).is_some() {
                collect_unready(s, project, it.item, None, depth + 1, out);
            }
            for (ei, e) in it.effects.iter().enumerate().filter(|(_, e)| e.enabled) {
                for m in e.masks.iter().filter(|m| m.mode != MaskMode::None) {
                    let Some(subject) = &m.subject else { continue };
                    let state = refusal(s, it, ei).map_or_else(|| state_of(s, it, subject), |w| Status::Unusable { reason: w.into() });
                    if !matches!(state, Status::Ready | Status::Absent) {
                        out.push((it.name.clone(), state));
                    }
                }
            }
        }
    }
}

/// What to say when a file would be written with masks left out.
pub fn unready_message(left_out: &[(String, Status)]) -> Option<String> {
    let (name, state) = left_out.first()?;
    let why = match state {
        Status::Unusable { reason } => reason.clone(),
        Status::Partly { .. } => "part of the clip needs analysis".into(),
        _ => "it needs analysis".into(),
    };
    let more = if left_out.len() > 1 { format!(" (and {} more)", left_out.len() - 1) } else { String::new() };
    Some(format!("The subject mask on “{name}” is not ready: {why}{more}. Analyze it, or delete the mask or set its mode to None."))
}

// ----------------------------------------------------------------------------------- background

/// Take over what background work has finished and look after the matte files. Called with the
/// other background work, once per UI frame and before each headless command.
pub fn poll(s: &mut Session) {
    if let Some(found) = s.subjects.checking.as_ref().and_then(|r| r.try_recv().ok()) {
        s.subjects.support = Some(found);
        s.subjects.checking = None;
    }
    settle_looks(s);
    let epoch = s.document_epoch;
    for j in s.subjects.jobs.iter().filter(|j| j.epoch != epoch) {
        if let Some(job) = s.jobs.iter().find(|x| x.id == j.job) {
            job.progress.cancel.store(true, Ordering::Relaxed);
        }
    }
    let jobs = &s.jobs;
    let running = |p: &Pending| jobs.iter().find(|j| j.id == p.job).is_some_and(|j| !j.progress.finished.load(Ordering::Acquire));
    let (still, over): (Vec<_>, Vec<_>) = std::mem::take(&mut s.subjects.jobs).into_iter().partition(running);
    s.subjects.jobs = still;
    let finished = !over.is_empty();
    for p in over {
        let error = s.jobs.iter().find(|j| j.id == p.job).and_then(|j| lock(&j.result).clone()).and_then(std::result::Result::err);
        if let Some(e) = error {
            s.error_toast("masks.analyze", e.clone());
            s.subjects.failed.insert(p.key, e);
        }
    }
    let changed = s.subjects.seen.as_ptr() != Arc::as_ptr(&s.project);
    // while an analysis runs its pictures show up now and then
    let pause = if s.subjects.jobs.is_empty() { 700 } else { 2000 };
    let due = s.subjects.looked.is_none_or(|t| t.elapsed() > std::time::Duration::from_millis(pause));
    if finished || changed || due {
        sync(s);
    }
}

/// Every subject mask of the project: its key, and the item it is on.
fn keys(project: &Project) -> Vec<String> {
    let mut out = Vec::new();
    for q in project.items.keys().filter_map(|i| project.sequence(*i)) {
        for it in q.video_tracks.iter().flat_map(|t| &t.items) {
            let subjects = it.effects.iter().flat_map(|e| &e.masks).filter_map(|m| m.subject.as_ref());
            out.extend(subjects.filter_map(|m| matte::key(project, it.item, m)));
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// Open the matte files the project's masks need, drop those that were deleted, and have the
/// pictures drawn again when that, or an analysis, changed what they show.
pub fn sync(s: &mut Session) {
    s.subjects.seen = Arc::downgrade(&s.project);
    s.subjects.looked = Some(web_time::Instant::now());
    let keys = keys(&s.project);
    if keys.is_empty() && s.subjects.shown.is_empty() {
        return;
    }
    let dir = cache_dir(s);
    let mut shown = HashMap::new();
    for key in keys {
        let path = dir.as_ref().map(|d| store::path_of(d, &key));
        if s.subjects.stores.get(&key).is_some_and(|x| !x.exists() || Some(&x.path) != path.as_ref()) {
            s.subjects.stores.remove(&key);
            matte::withdraw(&key);
        }
        if !s.subjects.stores.contains_key(&key)
            && let Some(x) = path.and_then(|p| Store::open(&p))
        {
            let x = Arc::new(x);
            matte::publish(&key, x.clone());
            s.subjects.stores.insert(key.clone(), x);
        }
        let state = s.subjects.stores.get(&key).map(|x| filmcraft_render::matte::MatteSource::stamp(x.as_ref()));
        shown.insert(key, state);
    }
    if shown != s.subjects.shown {
        s.subjects.shown = shown;
        s.bump_view();
    }
}

/// Stop every analysis: the project is replaced.
pub fn discard_jobs(s: &mut Session) {
    for p in std::mem::take(&mut s.subjects.jobs) {
        if let Some(j) = s.jobs.iter().find(|j| j.id == p.job) {
            j.progress.cancel.store(true, Ordering::Relaxed);
        }
    }
    s.subjects.looks.clear();
    s.subjects.outline = None;
}

/// Find out in the background what this computer can do. The interface calls it when it first
/// shows the controls.
pub fn start_check(s: &mut Session) {
    if s.subjects.support.is_some() || s.subjects.checking.is_some() {
        return;
    }
    let Some(seg) = s.subjects.segmenter.clone() else { return };
    let (tell, answer) = channel();
    let run = move || {
        let _ = tell.send(seg.check());
    };
    if std::thread::Builder::new().name("subject-check".into()).spawn(run).is_ok() {
        s.subjects.checking = Some(answer);
    }
}

impl Subjects {
    /// What this computer can do; `None` while that is not known yet.
    pub fn support(&self) -> Option<Support> {
        if self.segmenter.is_none() {
            return Some(Support::none("subject masks need the Mac app"));
        }
        self.support.clone()
    }
    /// Whether a picture is being looked at.
    pub fn looking(&self) -> bool {
        !self.looks.is_empty()
    }
}

fn support(s: &mut Session, _: &Value) -> Result<Value> {
    if let (None, Some(seg)) = (&s.subjects.support, s.subjects.segmenter.clone()) {
        s.subjects.support = Some(seg.check());
    }
    let one = |r: std::result::Result<(), String>| match r {
        Ok(()) => json!({"available": true}),
        Err(why) => json!({"available": false, "reason": why}),
    };
    let found = s.subjects.support().unwrap_or_else(|| Support::none("not known yet"));
    Ok(json!({"objects": one(found.objects), "people": one(found.people)}))
}

// ------------------------------------------------------------------------------------- commands

fn wants_wait(p: &Value) -> bool {
    bool_p(p, "wait").unwrap_or(false) || cfg!(target_arch = "wasm32")
}

/// The clip a command is about, checked to be one a subject mask works on, and its effect.
fn subject_clip(s: &Session, p: &Value, id: &str) -> Result<(TrackItem, usize)> {
    let clip = target_clip(s, p)?;
    let it = s.active_sequence().and_then(|q| q.find_item(clip)).map(|(_, it)| it.clone()).ok_or_else(|| bad(id, "no such clip"))?;
    let effect = match p.get("effect") {
        None | Some(Value::Null) => it.effects.iter().position(|e| e.effect == "opacity"),
        v => effect_index(&it.effects, v, None, clip),
    };
    let effect = effect.ok_or_else(|| bad(id, "no such effect on clip"))?;
    let e = &it.effects[effect];
    if e.effect == "motion" || e.def().is_none_or(|d| d.kind != filmcraft_project::EffectKind::Video) {
        return Err(bad(id, "that effect has no masks"));
    }
    if let Some(why) = refusal(s, &it, effect) {
        return Err(bad(id, why));
    }
    if offline(s, it.item) {
        return Err(bad(id, "the clip's media is offline: relink it first"));
    }
    Ok((it, effect))
}

/// The slate shown for a missing file is a picture too: never analyse that.
fn offline(s: &Session, item: ItemId) -> bool {
    s.project.resolve_media(item).is_none_or(|(owner, m, _)| {
        let gone = matches!(&m.media, filmcraft_project::MediaRef::File { path } if s.services.file_size(path).is_err());
        m.offline || gone || s.media.offline_status(owner).is_some()
    }) || s.source(item).is_none_or(|x| x.is_offline_slate())
}

fn pick(s: &mut Session, p: &Value) -> Result<Value> {
    const ID: &str = "masks.pickSubject";
    let (it, effect) = subject_clip(s, p, ID)?;
    let at = p.get("at").and_then(crate::masks::pt).ok_or_else(|| bad(ID, "need `at`: a place in clip pixels"))?;
    let mask = match p.get("mask") {
        None | Some(Value::Null) => None,
        Some(_) => {
            let sel = addressed(s, p, ID)?;
            let picks = find(s, sel).filter(|(_, _, m)| m.kind == SubjectKind::Object).map(|(_, _, m)| m.picks.len());
            match picks {
                Some(n) if n < MAX_PICKS => Some(sel.mask),
                Some(_) => return Err(bad(ID, "this mask has as many picks as it can hold")),
                None => return Err(bad(ID, "a mask of people has nothing to point at")),
            }
        }
    };
    let want = Want { clip: it.id, effect: json!(effect), mask, time: shown_time(s, &it, p), analyze: false, invert: false, label: "Select Object" };
    look(s, &it, want, Aim::Point(at), p)
}

/// The media time of the picture the clip shows at the command's time (else at the playhead).
fn shown_time(s: &Session, it: &TrackItem, p: &Value) -> Tick {
    it.source_time_at(time_p(s, p, "").unwrap_or(s.playhead()).clamp(it.start, it.end() - Tick(1)))
}

fn people(s: &mut Session, p: &Value) -> Result<Value> {
    const ID: &str = "masks.selectPeople";
    if let Some(Support { people: Err(why), .. }) = &s.subjects.support {
        return Err(bad(ID, why.clone()));
    }
    let (it, effect) = subject_clip(s, p, ID)?;
    let sel = put(s, it.id, effect, None, SubjectMask { kind: SubjectKind::People, picks: Vec::new() }, false, "Select People")?;
    Ok(json!({"clip": it.id.0, "effect": sel.effect, "mask": sel.mask}))
}

fn remove_background(s: &mut Session, p: &Value) -> Result<Value> {
    const ID: &str = "masks.removeBackground";
    let (it, effect) = subject_clip(s, &json!({"clip": p.get("clip")}), ID)?;
    let at = match p.get("at") {
        None | Some(Value::Null) => None,
        Some(v) => Some(crate::masks::pt(v).ok_or_else(|| bad(ID, "`at` is a place in clip pixels: [x, y]"))?),
    };
    let aim = match (at, str_p(p, "subject").unwrap_or("auto")) {
        (Some(at), "auto" | "object") => Aim::Point(at),
        (None, "auto") => Aim::Best,
        (None, "object") => Aim::Largest,
        (_, "people") => Aim::People,
        _ => return Err(bad(ID, "`subject` is auto, object or people")),
    };
    let want = Want { clip: it.id, effect: json!(effect), mask: None, time: shown_time(s, &it, p), analyze: true, invert: false, label: "Remove Background" };
    look(s, &it, want, aim, p)
}

/// What to look for in a picture.
#[derive(Clone, Copy)]
enum Aim {
    /// The thing at this place, in clip pixels.
    Point(Vec2),
    /// The thing that takes up most of the picture, the middle counting for more.
    Largest,
    People,
    /// People if there are any, else the largest thing.
    Best,
}

/// Look at one picture of the clip in the background, then do what is wanted with what is found.
fn look(s: &mut Session, it: &TrackItem, want: Want, aim: Aim, p: &Value) -> Result<Value> {
    let seg = s.subjects.segmenter.clone().ok_or_else(|| EngineError::Other("subject masks need the Mac app".into()))?;
    let source = s.source(it.item).ok_or_else(|| EngineError::Other("the clip has no media".into()))?;
    let (w, h) = s.project.source_size(it.item).ok_or_else(|| EngineError::Other("the clip has no picture".into()))?;
    let (_, size) = matte_size(w, h).ok_or_else(|| EngineError::Other("the picture is too large to analyse".into()))?;
    let time = want.time;
    let run = move || look_at(seg.as_ref(), &source, time, aim, (w, h), size);
    if wants_wait(p) {
        let found = run().map_err(EngineError::Other)?;
        return act(s, &want, found, true);
    }
    let (tell, answer) = channel();
    let run = move || {
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)).unwrap_or_else(|_| Err("internal error (see the crash log)".into()));
        let _ = tell.send(r);
    };
    std::thread::Builder::new().name("subject-look".into()).spawn(run).map_err(|e| EngineError::Other(format!("could not start looking: {e}")))?;
    // a click that comes while the one before is still being looked at replaces it
    s.subjects.looks.clear();
    s.subjects.looks.push(Look { want, epoch: s.document_epoch, answer });
    Ok(json!({"looking": true}))
}

fn look_at(
    seg: &dyn Segmenter,
    source: &filmcraft_media::SharedSource,
    time: Tick,
    aim: Aim,
    clip: (u32, u32),
    size: (usize, usize),
) -> std::result::Result<Looked, String> {
    let frame = source.video_frame(filmcraft_media::FrameRequest { time, scale: 1.0 }).map_err(|e| format!("the picture could not be read: {e}"))?;
    let rgba = picture_of(&frame, size).ok_or("the picture could not be read")?;
    let picture = Picture { w: size.0, h: size.1, rgba: &rgba };
    let lines = |m: &Matte| outline(m, clip);
    if matches!(aim, Aim::People | Aim::Best) {
        let m = seg.people(picture);
        let part = m.as_ref().ok().and_then(|m| Some(m.middle()?.1 / (m.w * m.h) as f32)).unwrap_or(0.0);
        match (aim, m) {
            (_, Ok(m)) if part > 0.01 => return Ok(Looked { kind: SubjectKind::People, at: (0.5, 0.5), lines: lines(&m) }),
            (Aim::People, Err(e)) => return Err(e),
            (Aim::People, _) => return Err("No people were found in this picture.".into()),
            _ => {}
        }
    }
    let found = seg.objects(picture)?;
    let map = found.map();
    let at = match aim {
        Aim::Point(p) => (p.x / f64::from(clip.0.max(1)), p.y / f64::from(clip.1.max(1))),
        _ => prominent(map).ok_or("No separate object was found in this picture. Move the playhead to a picture where it is clearer, or draw a mask.")?,
    };
    let n = map.at(at.0, at.1);
    if n == 0 {
        return Err("There is no separate object where you clicked. Click the middle of it, or try a picture where it is clearer.".into());
    }
    Ok(Looked { kind: SubjectKind::Object, at, lines: lines(&found.matte(&[n])?) })
}

/// A place well inside the most prominent thing.
fn prominent(map: &segment::ObjectMap) -> Option<(f64, f64)> {
    let mut weight = [0.0f64; 256];
    let (cx, cy) = (map.w as f64 / 2.0, map.h as f64 / 2.0);
    for (i, &n) in map.label.iter().enumerate().filter(|(_, n)| **n > 0) {
        let (dx, dy) = (((i % map.w) as f64 - cx) / cx, ((i / map.w) as f64 - cy) / cy);
        weight[usize::from(n)] += 1.5 - (dx * dx + dy * dy).sqrt().min(1.4);
    }
    let best = (1..256).max_by(|a, b| weight[*a].total_cmp(&weight[*b])).filter(|b| weight[*b] > 0.0)?;
    // the cell furthest from any other thing: grow inwards until nothing is left
    let mut inside: Vec<bool> = map.label.iter().map(|n| usize::from(*n) == best).collect();
    let mut last = inside.iter().position(|b| *b)?;
    loop {
        let at = |x: usize, y: usize| inside[y * map.w + x];
        let keep = |i: usize| {
            let (x, y) = (i % map.w, i / map.w);
            at(x, y) && x > 0 && y > 0 && x + 1 < map.w && y + 1 < map.h && at(x - 1, y) && at(x + 1, y) && at(x, y - 1) && at(x, y + 1)
        };
        let next: Vec<bool> = (0..inside.len()).map(keep).collect();
        match next.iter().position(|b| *b) {
            Some(i) => last = i,
            None => break,
        }
        inside = next;
    }
    Some((((last % map.w) as f64 + 0.5) / map.w as f64, ((last / map.w) as f64 + 0.5) / map.h as f64))
}

/// Lines around a matte in clip pixels: its half-way contour on a coarser grid, joined up.
pub fn outline(m: &Matte, clip: (u32, u32)) -> Vec<Vec<[f32; 2]>> {
    let step = (m.w.max(m.h) / 320).max(1);
    let (w, h) = (m.w.div_ceil(step) + 2, m.h.div_ceil(step) + 2);
    let on = |x: usize, y: usize| {
        x > 0 && y > 0 && x + 1 < w && y + 1 < h && m.px[(((y - 1) * step + step / 2).min(m.h - 1)) * m.w + ((x - 1) * step + step / 2).min(m.w - 1)] > 127
    };
    // walk the edges between cells with the subject on the right
    let mut edges: HashMap<(usize, usize), Vec<(usize, usize)>> = HashMap::new();
    let mut order = Vec::new();
    let mut add = |a: (usize, usize), b: (usize, usize)| {
        edges.entry(a).or_default().push(b);
        order.push(a);
    };
    for y in 1..h {
        for x in 1..w {
            match (on(x, y - 1), on(x, y)) {
                (false, true) => add((x, y), (x + 1, y)),
                (true, false) => add((x + 1, y), (x, y)),
                _ => {}
            }
            match (on(x - 1, y), on(x, y)) {
                (false, true) => add((x, y + 1), (x, y)),
                (true, false) => add((x, y), (x, y + 1)),
                _ => {}
            }
        }
    }
    let (kx, ky) = (clip.0 as f32 / m.w as f32, clip.1 as f32 / m.h as f32);
    let place = |(x, y): (usize, usize)| [(((x - 1) * step).min(m.w)) as f32 * kx, (((y - 1) * step).min(m.h)) as f32 * ky];
    let mut out = Vec::new();
    for start in order {
        let mut line = Vec::new();
        let mut at = start;
        while let Some(next) = edges.get_mut(&at).and_then(Vec::pop) {
            line.push(at);
            at = next;
        }
        if line.len() < 12 {
            continue;
        }
        // the middles of the cell edges, then an average along the line: a smooth curve
        let n = line.len();
        let raw: Vec<[f32; 2]> = line.into_iter().map(place).collect();
        let smooth = |i: usize| -> [f32; 2] { std::array::from_fn(|k| (0..5).map(|d| raw[(i + d + n - 2) % n][k]).sum::<f32>() / 5.0) };
        out.push((0..n).step_by(2).map(smooth).collect());
    }
    out
}

/// The outline of a mask's subject in the picture its clip shows at sequence time `t`: from its
/// matte, or, before there is one, as it was found when it was pointed at.
pub fn outline_at(s: &mut Session, at: MaskSel, t: Tick) -> Option<Arc<Outline>> {
    let (it, _, subject) = find(s, at)?;
    if t < it.start || t >= it.end() {
        return None;
    }
    let time = it.source_time_at(t);
    let Some(store) = store_of(s, it, subject).filter(|x| !x.records(time, time + Tick(1)).is_empty()) else {
        let near = s.project.item_rate(it.item).frame_duration();
        let own = s.subjects.outline.as_ref().filter(|o| o.clip == at.clip && (o.time - time).0.abs() < near.0);
        return own.cloned().map(Arc::new);
    };
    let from = store.records(time, time + Tick(1)).first()?.from;
    let key = (matte::key(&s.project, it.item, subject)?, matte::MatteSource::stamp(store.as_ref()), from);
    if let Some((k, o)) = &s.subjects.drawn
        && *k == key
    {
        return Some(o.clone());
    }
    let clip = s.project.source_size(it.item)?;
    let lines = outline(matte::MatteSource::matte(store.as_ref(), time)?.as_ref(), clip);
    let o = Arc::new(Outline { clip: at.clip, time, lines });
    s.subjects.drawn = Some((key, o.clone()));
    Some(o)
}

/// Pictures that were looked at in the background.
fn settle_looks(s: &mut Session) {
    let epoch = s.document_epoch;
    let mut found = Vec::new();
    s.subjects.looks.retain(|l| match l.answer.try_recv() {
        _ if l.epoch != epoch => false,
        Ok(r) => {
            found.push((l.want.clone(), r));
            false
        }
        Err(std::sync::mpsc::TryRecvError::Empty) => true,
        Err(std::sync::mpsc::TryRecvError::Disconnected) => false,
    });
    for (want, r) in found {
        let done = r.map_err(EngineError::Other).and_then(|l| act(s, &want, l, false));
        if let Err(e) = done {
            s.subjects.outline = None;
            s.error_toast("masks.pickSubject", e.to_string());
        }
    }
}

/// Make or correct the mask that was wanted.
fn act(s: &mut Session, want: &Want, found: Looked, wait: bool) -> Result<Value> {
    let it = s.active_sequence().and_then(|q| q.find_item(want.clip)).map(|(_, it)| it.clone()).ok_or_else(|| bad("masks", "the clip is gone"))?;
    let (w, h) = s.project.source_size(it.item).unwrap_or((1, 1));
    let effect = effect_index(&it.effects, Some(&want.effect), None, want.clip).ok_or_else(|| bad("masks", "the effect is gone"))?;
    let mut subject = SubjectMask { kind: found.kind, picks: Vec::new() };
    if found.kind == SubjectKind::Object {
        if let Some(old) = want.mask.and_then(|m| it.effects[effect].masks.get(m)).and_then(|m| m.subject.as_ref()) {
            subject.picks = old.picks.clone();
        }
        // pointing again at the same picture replaces what was pointed at there
        let near = s.project.item_rate(it.item).frame_duration();
        subject.picks.retain(|p| (p.time - want.time).0.abs() >= near.0);
        subject.picks.push(SubjectPick { time: want.time, at: Vec2::new(found.at.0 * f64::from(w), found.at.1 * f64::from(h)) });
        subject.picks.sort_by_key(|p| p.time);
    }
    let mark = s.undo_mark();
    let sel = put(s, want.clip, effect, want.mask, subject, want.invert, want.label)?;
    s.subjects.outline = Some(Outline { clip: want.clip, time: want.time, lines: found.lines });
    let mut out = json!({"clip": want.clip.0, "effect": sel.effect, "mask": sel.mask, "subject": found.kind});
    if want.analyze {
        match start(s, sel, wait) {
            Ok(v) => out["analysis"] = v,
            Err(e) => {
                // one step that failed leaves nothing half done
                s.revert_to(mark);
                return Err(e);
            }
        }
    }
    Ok(out)
}

/// Add a subject mask to the effect, or give the mask that is there this subject; one undo step.
fn put(s: &mut Session, clip: ClipId, effect: usize, mask: Option<usize>, subject: SubjectMask, invert: bool, label: &str) -> Result<MaskSel> {
    let seq = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    let sel = s.edit(label, move |pr, st| {
        let q = pr.sequence_mut(seq).ok_or(EngineError::NoSequence)?;
        let (_, it) = q.find_item_mut(clip).ok_or(filmcraft_edit::EditError::NoItem(clip))?;
        let e = it.effects.get_mut(effect).ok_or_else(|| bad("masks", "the effect is gone"))?;
        let mask = match mask {
            Some(i) => {
                e.masks.get_mut(i).ok_or_else(|| bad("masks", "the mask is gone"))?.subject = Some(subject);
                i
            }
            None => {
                let kind = if subject.kind == SubjectKind::People { "People" } else { "Object" };
                let taken = |n: usize| e.masks.iter().any(|m| m.name == format!("{kind} ({n})"));
                let n = (1..).find(|n| !taken(*n)).unwrap_or(1);
                let mut m = Mask::of_subject(format!("{kind} ({n})"), subject);
                m.inverted = invert;
                e.masks.push(m);
                e.masks.len() - 1
            }
        };
        let sel = MaskSel { clip, effect, mask };
        st.selected_mask = Some(sel);
        st.selected_effect = None;
        Ok(sel)
    })?;
    sync(s);
    Ok(sel)
}

fn analyze(s: &mut Session, p: &Value) -> Result<Value> {
    let sel = addressed(s, p, "masks.analyze")?;
    start(s, sel, wants_wait(p))
}

/// Start (or go on with) the analysis a mask needs.
fn start(s: &mut Session, sel: MaskSel, wait: bool) -> Result<Value> {
    const ID: &str = "masks.analyze";
    let (it, _, subject) = find(s, sel).ok_or_else(|| bad(ID, "that mask is gone"))?;
    let (it, subject) = (it.clone(), subject.clone());
    if let Some(why) = refusal(s, &it, sel.effect) {
        return Err(bad(ID, why));
    }
    if offline(s, it.item) {
        return Err(bad(ID, "the clip's media is offline: relink it first"));
    }
    let key = matte::key(&s.project, it.item, &subject).ok_or_else(|| bad(ID, "the clip has no media"))?;
    if s.subjects.jobs.iter().any(|j| j.key == key) {
        return Err(bad(ID, "this subject is already being analyzed"));
    }
    let segmenter = s.subjects.segmenter.clone().ok_or_else(|| EngineError::Other("subject masks need the Mac app".into()))?;
    let source = filmcraft_media::exact_source(s.source(it.item).ok_or_else(|| bad(ID, "the clip has no media"))?);
    let (w, h) = s.project.source_size(it.item).ok_or_else(|| bad(ID, "the clip has no picture"))?;
    let (_, size) = matte_size(w, h).ok_or_else(|| bad(ID, "the picture is too large to analyse"))?;
    if matches!(state_of(s, &it, &subject), Status::Ready | Status::Absent) {
        return Ok(json!({"ready": true}));
    }
    let store = match s.subjects.stores.get(&key).filter(|x| x.exists() && x.size() == size) {
        Some(x) => x.clone(),
        None => {
            let dir = cache_dir(s).ok_or_else(|| EngineError::Other("there is no folder to keep the mattes in".into()))?;
            let x = Store::create(&store::path_of(&dir, &key), size).map_err(|e| EngineError::Other(format!("the mattes could not be saved: {e}")))?;
            let x = Arc::new(x);
            matte::publish(&key, x.clone());
            s.subjects.stores.insert(key.clone(), x.clone());
            x
        }
    };
    let writer = store.write().ok_or_else(|| bad(ID, "this subject is being analyzed in another window"))?;
    let points = subject.picks.iter().map(|p| Point { time: p.time, at: (p.at.x / f64::from(w.max(1)), p.at.y / f64::from(h.max(1))) }).collect();
    let task = Task::new(source, segmenter, (subject.kind, points), used(&it), writer);
    let id = s.next_job_id();
    let what = if subject.kind == SubjectKind::People { "people" } else { "the object" };
    let job = crate::Job::new(id, format!("Cutting out {what}: {}", it.name), crate::JobKind::Other);
    let (prog, result) = (job.progress.clone(), job.result.clone());
    let run = {
        let (prog, result) = (prog.clone(), result.clone());
        move || {
            let t0 = web_time::Instant::now();
            let r = task.run(&prog);
            let seconds = t0.elapsed().as_secs_f64();
            let r = r.map(|d| {
                let fps = d.pictures as f64 / seconds.max(1e-6);
                *lock(&prog.status) = if d.stopped {
                    format!("Stopped after {} pictures; Analyze goes on from there", d.pictures)
                } else {
                    format!("{} pictures at {fps:.0} a second", d.pictures)
                };
                filmcraft_export::Report { frames: d.pictures, seconds, render_fps: fps, ..Default::default() }
            });
            if let Err(e) = &r {
                *lock(&prog.status) = e.clone();
                *lock(&prog.error) = Some(e.clone());
            }
            *lock(&result) = Some(r);
            prog.finished.store(true, Ordering::Release);
        }
    };
    let run = crate::export_tools::guard_job(prog, result.clone(), run);
    s.jobs.push(job);
    s.subjects.failed.remove(&key);
    s.subjects.jobs.push(Pending { job: id, key, epoch: s.document_epoch });
    if wait {
        run();
        poll(s);
        if let Some(Err(e)) = lock(&result).clone() {
            return Err(EngineError::Other(e));
        }
    } else {
        crate::export_tools::spawn_job(s, id, "subject-analysis", run)?;
    }
    let st = s.jobs.iter().find(|j| j.id == id).map(crate::Job::to_json).unwrap_or(Value::Null);
    Ok(json!({"job": id, "status": st, "uncertain": doubts(s, sel).len()}))
}

fn lock<T>(m: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn cancel(s: &mut Session, p: &Value) -> Result<Value> {
    const ID: &str = "masks.cancelAnalysis";
    let sel = addressed(s, p, ID)?;
    let (it, _, subject) = find(s, sel).ok_or_else(|| bad(ID, "that mask is gone"))?;
    let key = matte::key(&s.project, it.item, subject);
    let job = s.subjects.jobs.iter().find(|j| Some(&j.key) == key.as_ref()).map(|j| j.job).ok_or_else(|| bad(ID, "this subject is not being analyzed"))?;
    if let Some(j) = s.jobs.iter().find(|j| j.id == job) {
        j.progress.cancel.store(true, Ordering::Relaxed);
    }
    Ok(json!({"job": job}))
}

/// A subject mask for `masks.list`: what was picked and how far it is; null for a drawn mask.
pub(crate) fn describe(s: &Session, at: MaskSel) -> Value {
    let Some((_, _, m)) = find(s, at) else { return Value::Null };
    let picks: Vec<Value> = m.picks.iter().map(|p| json!({"time": p.time.0, "at": [p.at.x, p.at.y]})).collect();
    json!({"kind": m.kind, "picks": picks, "status": status(s, at)})
}

fn uncertain(s: &mut Session, p: &Value) -> Result<Value> {
    let sel = addressed(s, p, "masks.uncertain")?;
    sync(s);
    let rate = s.sequence_rate();
    let one = |r: &Range| {
        json!({
            "start": r.start.0, "end": r.end.0, "startSeconds": r.start.seconds(), "endSeconds": r.end.seconds(),
            "frames": rate.frame_at(r.end - Tick(1)) - rate.frame_at(r.start) + 1, "why": r.why,
        })
    };
    let ranges: Vec<Value> = doubts(s, sel).iter().map(one).collect();
    Ok(json!({"clip": sel.clip.0, "effect": sel.effect, "mask": sel.mask, "status": status(s, sel), "ranges": ranges}))
}
