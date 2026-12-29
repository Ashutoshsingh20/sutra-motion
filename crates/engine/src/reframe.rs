//! Sequence ▸ Auto Reframe Sequence: a copy of the sequence in another shape (vertical, square, …) whose clips stay on
//! their subject.
//!
//! The host's [`Viewer`](crate::media_search::Viewer) says where people, faces or the most striking things are in a
//! picture twice a second. For each clip the crop that shows most of them is found ([`best_centre`]), its path is
//! steadied ([`path`]) and written as Position keyframes, so everything can be corrected by hand. The original sequence
//! is not touched.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, PoisonError};

use filmcraft_geom::Vec2;
use filmcraft_media::{FrameRequest, SharedSource};
use filmcraft_project::{ClipId, ItemId, ItemKind, ParamValue, Sequence, TrackItem};
use filmcraft_time::Tick;
use serde_json::{Value, json};

use crate::commands::{CommandSpec, NamedKeys, bad, bool_p, has_seq, str_p, u64_p};
use crate::media_search::{Seen, Viewer};
use crate::smart_mask::analyse::picture_of;
use crate::smart_mask::segment::Picture;
use crate::{EngineError, Result, Session};

/// Seconds between two pictures that are looked at, and the most of them in one clip.
const EVERY: f64 = 0.5;
const MOST: i64 = 600;
/// The longer side of a picture that is looked at.
const SIDE: usize = 640;
/// A subject that jumps this far between two pictures (as a share of the picture) was cut to, not followed.
const JUMP: f64 = 0.22;

/// How closely the crop follows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Motion {
    /// Seconds its path is averaged over.
    window: f64,
    /// Movement smaller than this share of the picture is ignored.
    still: f64,
}

impl Motion {
    pub(crate) fn named(name: &str) -> Option<Self> {
        Some(match name {
            "slower" => Motion { window: 3.0, still: 0.12 },
            "default" => Motion { window: 1.5, still: 0.07 },
            "faster" => Motion { window: 0.7, still: 0.03 },
            _ => return None,
        })
    }
}

/// The new frame size for an aspect, keeping the shorter side of the old one.
pub fn size_for(aspect: (u32, u32), old: (u32, u32)) -> (u32, u32) {
    let short = f64::from(old.0.min(old.1));
    let (a, b) = (f64::from(aspect.0), f64::from(aspect.1));
    let (w, h) = if a >= b { (short * a / b, short) } else { (short, short * b / a) };
    let even = |v: f64| ((v / 2.0).round() as u32 * 2).clamp(16, 8192);
    (even(w), even(h))
}

/// The centre of the window (`w` × `h`, as shares of the picture) that shows most of what was seen, or `None` when
/// nothing was. Things that do not fit count by how much of them does.
pub fn best_centre(seen: &[Seen], w: f64, h: f64) -> Option<(f64, f64)> {
    let inside = |a: f64, b: f64, from: f64, to: f64| ((b.min(to) - a.max(from)).max(0.0) / (b - a).max(1e-6)).min(1.0);
    let clamp = |c: f64, size: f64| if size >= 1.0 { 0.5 } else { c.clamp(size / 2.0, 1.0 - size / 2.0) };
    let shown = |cx: f64, cy: f64| {
        let sum = |s: &Seen| {
            let x = inside(s.x - s.w / 2.0, s.x + s.w / 2.0, cx - w / 2.0, cx + w / 2.0);
            let y = inside(s.y - s.h / 2.0, s.y + s.h / 2.0, cy - h / 2.0, cy + h / 2.0);
            s.weight * x * y
        };
        seen.iter().map(sum).sum::<f64>()
    };
    // the best window is centred on one thing or between two of them
    let mut centres: Vec<(f64, f64)> = seen.iter().map(|s| (s.x, s.y)).collect();
    for (i, a) in seen.iter().enumerate().take(12) {
        centres.extend(seen.iter().skip(i + 1).take(12).map(|b| ((a.x + b.x) / 2.0, (a.y + b.y) / 2.0)));
    }
    let score = |c: &(f64, f64)| {
        let (cx, cy) = (clamp(c.0, w), clamp(c.1, h));
        // of windows that show the same, the one with the main thing nearest its middle
        let off = seen.iter().map(|s| s.weight * ((s.x - cx).abs() + (s.y - cy).abs())).sum::<f64>();
        shown(cx, cy) - off * 1e-3
    };
    centres.into_iter().max_by(|a, b| score(a).total_cmp(&score(b))).map(|(x, y)| (clamp(x, w), clamp(y, h)))
}

/// A steady path through `points` (time, centre): smoothed over the motion's window, still where little happens, with a
/// clean jump where the subject jumps. Only the points a straight line would miss are kept.
pub fn path(points: &[(Tick, (f64, f64))], motion: Motion, frame: Tick) -> Vec<(Tick, (f64, f64))> {
    // one picture that disagrees with both of its neighbours was a mistake
    let median = |a: f64, b: f64, c: f64| a.max(b).min(a.min(b).max(c));
    let calm: Vec<(Tick, (f64, f64))> = points
        .iter()
        .enumerate()
        .map(|(i, p)| match (i.checked_sub(1).and_then(|k| points.get(k)), points.get(i + 1)) {
            (Some(a), Some(b)) => (p.0, (median(a.1.0, p.1.0, b.1.0), median(a.1.1, p.1.1, b.1.1))),
            _ => *p,
        })
        .collect();
    // a long step is a cut, unless the step before or after it goes on the same way: that is something fast
    let step = |i: usize, axis: fn(&(f64, f64)) -> f64| match (i.checked_sub(1).and_then(|k| calm.get(k)), calm.get(i)) {
        (Some(a), Some(b)) => axis(&b.1) - axis(&a.1),
        _ => 0.0,
    };
    let cut = |i: usize, axis: fn(&(f64, f64)) -> f64| {
        let d = step(i, axis);
        let goes_on = |n: f64| n * d > 0.0 && n.abs() >= d.abs() * 0.5;
        d.abs() >= JUMP && !goes_on(step(i.saturating_sub(1), axis)) && !goes_on(step(i + 1, axis))
    };
    let mut shots: Vec<Vec<(Tick, (f64, f64))>> = Vec::new();
    for (i, p) in calm.iter().enumerate() {
        match shots.last_mut().filter(|_| !cut(i, |c| c.0) && !cut(i, |c| c.1)) {
            Some(shot) => shot.push(*p),
            None => shots.push(vec![*p]),
        }
    }
    let mut out: Vec<(Tick, (f64, f64))> = Vec::new();
    for shot in shots {
        let mean = |of: &[(Tick, (f64, f64))]| {
            let n = of.len().max(1) as f64;
            (of.iter().map(|p| p.1.0).sum::<f64>() / n, of.iter().map(|p| p.1.1).sum::<f64>() / n)
        };
        let half = Tick::from_seconds_f64(motion.window / 2.0);
        // The place on the straight line that fits the window best. In the middle of a shot that is the average; at its
        // ends, where the window has one side only, an average would lag behind something that moves.
        let fitted = |at: Tick| {
            let near: Vec<(Tick, (f64, f64))> = shot.iter().filter(|q| (q.0.0 - at.0).abs() <= half.0).copied().collect();
            let (cx, cy) = mean(&near);
            let time = |t: Tick| (t.0 - at.0) as f64 / half.0.max(1) as f64;
            let middle = near.iter().map(|q| time(q.0)).sum::<f64>() / near.len().max(1) as f64;
            let spread: f64 = near.iter().map(|q| (time(q.0) - middle).powi(2)).sum();
            let slope = |axis: fn(&(f64, f64)) -> f64, c: f64| {
                if spread > 1e-9 { near.iter().map(|q| (time(q.0) - middle) * (axis(&q.1) - c)).sum::<f64>() / spread } else { 0.0 }
            };
            (cx - slope(|c| c.0, cx) * middle, cy - slope(|c| c.1, cy) * middle)
        };
        let smooth: Vec<(Tick, (f64, f64))> = shot.iter().map(|p| (p.0, fitted(p.0))).collect();
        let spread = |f: fn(&(f64, f64)) -> f64| {
            let (lo, hi) = smooth.iter().map(|p| f(&p.1)).fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), v| (a.min(v), b.max(v)));
            hi - lo
        };
        let still = spread(|p| p.0) < motion.still && spread(|p| p.1) < motion.still;
        let kept = if still { vec![(shot.first().map_or(Tick::ZERO, |p| p.0), mean(&shot))] } else { straightened(&smooth, 0.008) };
        // the shot before holds until this one begins
        if let (Some(last), Some(first)) = (out.last().copied(), kept.first()) {
            let end = Tick(first.0.0 - frame.0);
            if end > last.0 {
                out.push((end, last.1));
            }
        }
        out.extend(kept);
    }
    out
}

/// The points of a line that are needed to stay within `off` of it.
fn straightened(line: &[(Tick, (f64, f64))], off: f64) -> Vec<(Tick, (f64, f64))> {
    let (Some(first), Some(last)) = (line.first(), line.last()) else { return Vec::new() };
    let long = (last.0.0 - first.0.0).max(1) as f64;
    let miss = |p: &(Tick, (f64, f64))| {
        let u = (p.0.0 - first.0.0) as f64 / long;
        let at = (first.1.0 + (last.1.0 - first.1.0) * u, first.1.1 + (last.1.1 - first.1.1) * u);
        (p.1.0 - at.0).abs().max((p.1.1 - at.1).abs())
    };
    let worst = line.iter().enumerate().max_by(|a, b| miss(a.1).total_cmp(&miss(b.1)));
    match worst {
        Some((i, p)) if miss(p) > off && i > 0 && i + 1 < line.len() => {
            let mut out = straightened(&line[..=i], off);
            out.pop();
            out.extend(straightened(&line[i..], off));
            out
        }
        _ if line.len() == 1 => vec![*first],
        _ => vec![*first, *last],
    }
}

/// Where a clip's layer stands: its picture's size, and its Position, Scale and Anchor in the old frame.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Placed {
    size: (f64, f64),
    position: (f64, f64),
    scale: f64,
    anchor: (f64, f64),
}

/// A clip to look at: its media, the media times and the timeline of its part.
struct Work {
    clip: ClipId,
    name: String,
    source: SharedSource,
    times: Vec<Tick>,
    placed: Placed,
}

/// Media time and the subject's place in the layer, as shares of the picture.
type Found = Vec<(ClipId, Vec<(Tick, (f64, f64))>)>;

pub struct Pending {
    job: u64,
    seq: ItemId,
    size: (u32, u32),
    name: String,
    motion: Motion,
    found: Arc<Mutex<Option<Found>>>,
    epoch: u64,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn placed(s: &Session, it: &TrackItem) -> Option<Placed> {
    let (w, h) = s.project.source_size(it.item)?;
    let motion = it.effect("motion")?;
    let number = |id: &str, or: f64| motion.params.get(id).map_or(or, |p| p.value_at(Tick::ZERO).as_f64().unwrap_or(or));
    let point = |id: &str| {
        let v = motion.vec2_at(id, Tick::ZERO);
        (v.x, v.y)
    };
    Some(Placed { size: (f64::from(w), f64::from(h)), position: point("position"), scale: number("scale", 100.0) / 100.0, anchor: point("anchor") })
}

/// Whether the clip's picture covers the old frame, as a shot does and a picture in picture or a logo does not.
fn covers(p: &Placed, frame: (f64, f64)) -> bool {
    let left = p.position.0 - p.anchor.0 * p.scale;
    let top = p.position.1 - p.anchor.1 * p.scale;
    let slack = 0.02;
    left <= frame.0 * slack
        && top <= frame.1 * slack
        && left + p.size.0 * p.scale >= frame.0 * (1.0 - slack)
        && top + p.size.1 * p.scale >= frame.1 * (1.0 - slack)
}

fn moves(it: &TrackItem) -> bool {
    it.effect("motion").is_some_and(|m| m.params.values().any(|p| !p.keyframes.is_empty()))
}

fn begin(s: &mut Session, p: &Value) -> Result<Value> {
    const ID: &str = "sequence.autoReframe";
    let seq = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?.clone();
    let old = (q.settings.width, q.settings.height);
    let size = match (str_p(p, "aspect"), u64_p(p, "width"), u64_p(p, "height")) {
        (_, Some(w), Some(h)) if (16..=8192).contains(&w) && (16..=8192).contains(&h) => (w as u32 & !1, h as u32 & !1),
        (Some(a), None, None) => {
            let sides = a.split_once(':').and_then(|(w, h)| Some((w.trim().parse::<u32>().ok()?, h.trim().parse::<u32>().ok()?)));
            size_for(sides.filter(|(w, h)| (1..=64).contains(w) && (1..=64).contains(h)).ok_or_else(|| bad(ID, "`aspect` is two numbers like 9:16"))?, old)
        }
        _ => return Err(bad(ID, "need `aspect`, or `width` and `height` from 16 to 8192")),
    };
    if size == old {
        return Err(bad(ID, format!("the sequence is {} × {} already", old.0, old.1)));
    }
    let motion = Motion::named(str_p(p, "motion").unwrap_or("default")).ok_or_else(|| bad(ID, "`motion` is slower, default or faster"))?;
    let viewer = s.media_search.viewer.clone().ok_or_else(|| bad(ID, "following the subject needs the Mac app"))?;
    let old_name = s.project.item(seq).map(|i| i.name.clone()).unwrap_or_default();
    let name = str_p(p, "name").map_or_else(|| format!("{old_name} {} × {}", size.0, size.1), str::to_string);
    let work = work(s, &q);
    let id = s.next_job_id();
    let job = crate::Job::new(id, format!("Auto Reframe: {name}"), crate::JobKind::Other);
    let total: usize = work.iter().map(|w| w.times.len()).sum();
    job.progress.total.store(total as u64, Ordering::Relaxed);
    let (prog, result, found) = (job.progress.clone(), job.result.clone(), Arc::new(Mutex::new(None)));
    let frame = (f64::from(old.0), f64::from(old.1));
    let cover = (f64::from(size.0) / frame.0).max(f64::from(size.1) / frame.1);
    let window = (f64::from(size.0) / (frame.0 * cover), f64::from(size.1) / (frame.1 * cover));
    let run = {
        let (prog, result, found) = (prog.clone(), result.clone(), found.clone());
        move || {
            let t0 = web_time::Instant::now();
            let r = look(&work, &*viewer, frame, window, &prog);
            let seconds = t0.elapsed().as_secs_f64();
            if let Err(e) = &r {
                *lock(&prog.error) = Some(e.clone());
                *lock(&prog.status) = e.clone();
            }
            let r = r.map(|done| {
                *lock(&found) = Some(done);
                filmcraft_export::Report { frames: total as u64, seconds, ..Default::default() }
            });
            *lock(&result) = Some(r);
            prog.finished.store(true, Ordering::Release);
        }
    };
    let run = crate::export_tools::guard_job(prog, result.clone(), run);
    s.jobs.push(job);
    s.reframe_jobs.push(Pending { job: id, seq, size, name, motion, found, epoch: s.document_epoch });
    if bool_p(p, "wait").unwrap_or(false) || cfg!(target_arch = "wasm32") {
        run();
        if let Some(Err(e)) = lock(&result).clone() {
            s.reframe_jobs.retain(|r| r.job != id);
            return Err(EngineError::Other(e));
        }
        let made = poll(s).ok_or(EngineError::NoSequence)??;
        return Ok(json!({"job": id, "sequence": made.0, "width": size.0, "height": size.1}));
    }
    crate::export_tools::spawn_job(s, id, "auto-reframe", run)?;
    Ok(json!({"job": id, "width": size.0, "height": size.1}))
}

/// The clips of `q` that are shots of media, with the times to look at.
fn work(s: &Session, q: &Sequence) -> Vec<Work> {
    let frame = (f64::from(q.settings.width), f64::from(q.settings.height));
    let mut out = Vec::new();
    for it in q.video_tracks.iter().flat_map(|t| &t.items).filter(|it| it.enabled) {
        let media = s.project.item(it.item).is_some_and(|i| matches!(&i.kind, ItemKind::Media(m) if !m.offline) || matches!(i.kind, ItemKind::Subclip { .. }));
        let Some(place) = placed(s, it).filter(|p| media && covers(p, frame) && !moves(it)) else { continue };
        let Some(source) = s.source(it.item) else { continue };
        let still = source.info().kind == filmcraft_media::MediaKind::Still || it.frame_hold.is_some();
        let step = Tick::from_seconds_f64(EVERY).max(Tick(it.duration.0 / MOST + 1));
        // from the first frame to the last one: what moves is not where it was half a second later
        let frame = q.settings.frame_rate.frame_duration().0.max(1);
        let last = (it.duration.0 / frame - 1).max(0);
        let steps = if still { 0 } else { (last * frame / step.0).max(1).min(last) };
        let times = (0..=steps).map(|n| it.source_time_at(it.start + Tick(if steps == 0 { last / 2 } else { last * n / steps } * frame))).collect();
        out.push(Work { clip: it.id, name: it.name.clone(), source, times, placed: place });
    }
    out
}

fn look(
    work: &[Work],
    viewer: &dyn Viewer,
    frame: (f64, f64),
    window: (f64, f64),
    progress: &filmcraft_export::Progress,
) -> std::result::Result<Found, String> {
    let mut out = Vec::new();
    let mut problem: Option<String> = None;
    for w in work {
        // the window of the new frame, as shares of this clip's picture
        let size = (window.0 * frame.0 / (w.placed.size.0 * w.placed.scale), window.1 * frame.1 / (w.placed.size.1 * w.placed.scale));
        let mut points: Vec<(Tick, (f64, f64))> = Vec::new();
        for time in &w.times {
            if progress.cancel.load(Ordering::Relaxed) {
                return Err("stopped".into());
            }
            let seen = w.source.video_frame(FrameRequest { time: *time, scale: 0.5 }).map_err(|e| e.to_string()).and_then(|f| {
                let long = f.width.max(f.height).max(1) as usize;
                let side = |n: u32| (n as usize * SIDE.min(long) / long).max(16);
                let (pw, ph) = (side(f.width), side(f.height));
                let rgba = picture_of(&f, (pw, ph)).ok_or("the picture could not be read")?;
                viewer.subjects(Picture { w: pw, h: ph, rgba: &rgba })
            });
            match seen {
                // nothing in this picture: the crop stays where it was
                Ok(seen) => points.extend(best_centre(&seen, size.0, size.1).map(|c| (*time, c))),
                Err(e) => problem = Some(format!("{}: {e}", w.name)),
            }
            progress.done.fetch_add(1, Ordering::Relaxed);
        }
        points.sort_by_key(|p| p.0);
        points.dedup_by_key(|p| p.0);
        out.push((w.clip, points));
    }
    match problem {
        Some(e) if out.iter().all(|(_, p)| p.is_empty()) && !work.is_empty() => Err(e),
        _ => Ok(out),
    }
}

/// Make the sequences of finished jobs. Called every frame; returns the sequence made last, or why it could not be.
pub fn poll(s: &mut Session) -> Option<Result<ItemId>> {
    let mut made = None;
    let mut i = 0;
    while let Some(p) = s.reframe_jobs.get(i) {
        let job = s.jobs.iter().find(|j| j.id == p.job);
        if job.is_some_and(|j| !j.progress.finished.load(Ordering::Acquire)) {
            i += 1;
            continue;
        }
        let p = s.reframe_jobs.remove(i);
        let Some(found) = lock(&p.found).take() else { continue };
        let r = if p.epoch != s.document_epoch || s.project.sequence(p.seq).is_none() {
            Err(EngineError::Other("the sequence is gone; nothing was made".into()))
        } else {
            make(s, &p, &found)
        };
        match &r {
            Ok(_) => s.toast(format!("Auto Reframe made {}", p.name)),
            Err(e) => s.error_toast("sequence.autoReframe", format!("Auto Reframe: {e}")),
        }
        made = Some(r);
    }
    made
}

fn make(s: &mut Session, p: &Pending, found: &Found) -> Result<ItemId> {
    s.one_undo_step_or_none("Auto Reframe Sequence", |s| {
        let src = s.project.item(p.seq).cloned().ok_or(EngineError::NoSequence)?;
        let ItemKind::Sequence(before) = &src.kind else { return Err(EngineError::NoSequence) };
        let before = before.clone();
        let (seq, name, size) = (p.seq, p.name.clone(), p.size);
        let label = src.label;
        let id = {
            let before = before.clone();
            s.edit("Auto Reframe Sequence", move |pr, st| {
                let mut q = (*before).clone();
                (q.settings.width, q.settings.height) = size;
                // the copy's tracks, clips and markers get ids of their own
                q.reassign_ids(&mut || pr.alloc_id());
                q.check().map_err(EngineError::Other)?;
                let bin = pr.root.parent_of(seq).filter(|b| b.0 != 0);
                let id = pr.add_item(&name, label, ItemKind::Sequence(Arc::new(q)), bin);
                st.active_sequence = Some(id);
                if !st.open_sequences.contains(&id) {
                    st.open_sequences.push(id);
                }
                st.selection.clear();
                st.project_selection = vec![id];
                Ok(id)
            })?
        };
        s.events.push(crate::Event::OpenSequence(id));
        let old = (f64::from(before.settings.width), f64::from(before.settings.height));
        let new = (f64::from(size.0), f64::from(size.1));
        // clips of the copy stand where those of the original do
        let copies: Vec<ClipId> =
            s.project.sequence(id).map(|q| q.video_tracks.iter().flat_map(|t| t.items.iter().map(|i| i.id)).collect()).unwrap_or_default();
        let originals: Vec<TrackItem> = before.video_tracks.iter().flat_map(|t| t.items.iter().cloned()).collect();
        let frame = before.settings.frame_rate.frame_duration();
        for (it, copy) in originals.iter().zip(copies) {
            place(s, it, copy, (old, new), found.iter().find(|(c, _)| *c == it.id).map(|(_, points)| path(points, p.motion, frame)))?;
        }
        Ok(id)
    })
}

/// Set the Motion of the copy of `it` for the new frame.
fn place(s: &mut Session, it: &TrackItem, copy: ClipId, (old, new): ((f64, f64), (f64, f64)), line: Option<Vec<(Tick, (f64, f64))>>) -> Result<()> {
    let Some(p) = placed(s, it) else { return Ok(()) };
    let motion = |s: &mut Session, param: &str, value: Value| {
        s.execute("effects.setParam", json!({"clip": copy.0, "effect": "motion", "param": param, "value": value})).map(|_| ())
    };
    let cover = (new.0 / old.0).max(new.1 / old.1);
    let fit = (new.0 / old.0).min(new.1 / old.1);
    let Some(line) = line else {
        if moves(it) {
            // its own keyframes stay; where they lead in the new shape is for a person to judge
            return Ok(());
        }
        // a picture that fills the frame and could not be looked at is cropped in its middle; a title, a logo or a
        // picture in picture keeps its place and stays whole
        let grow = if covers(&p, old) && !matches!(s.project.item(it.item).map(|i| &i.kind), Some(ItemKind::Graphic { .. })) { cover } else { fit };
        motion(s, "scale", json!(p.scale * grow * 100.0))?;
        let near = |v: f64, old: f64, new: f64| if grow == cover { new / 2.0 + (v - old / 2.0) * grow } else { v / old * new };
        return motion(s, "position", json!([near(p.position.0, old.0, new.0), near(p.position.1, old.1, new.1)]));
    };
    // the scale at which the picture fills the new frame, not less than its own
    let scale = (p.scale * cover).max((new.0 / p.size.0).max(new.1 / p.size.1));
    motion(s, "scale", json!(scale * 100.0))?;
    // Position for a subject at `c` in the picture: the subject in the middle, as far as the picture reaches
    let at = |c: (f64, f64)| {
        let one = |c: f64, size: f64, anchor: f64, frame: f64| {
            let edge = (frame / 2.0 - c * size * scale).clamp((frame - size * scale).min(0.0), 0.0);
            edge + anchor * scale
        };
        Vec2::new(one(c.0, p.size.0, p.anchor.0, new.0), one(c.1, p.size.1, p.anchor.1, new.1))
    };
    let first = at(line.first().map_or((0.5, 0.5), |(_, c)| *c));
    motion(s, "position", json!([first.x, first.y]))?;
    if line.len() < 2 {
        return Ok(());
    }
    s.edit_sequence("Auto Reframe Sequence", |q, _, _| {
        let (_, it) = q.find_item_mut(copy).ok_or(filmcraft_edit::EditError::NoItem(copy))?;
        let motion = it.effects.iter_mut().find(|e| e.effect == "motion").and_then(|e| e.params.get_mut("position"));
        let position = motion.ok_or_else(|| EngineError::Other(format!("{} has no Position", it.name)))?;
        for (time, c) in &line {
            position.put_keyframe(*time, ParamValue::Vec2(at(*c)));
        }
        Ok(())
    })
}

pub(crate) fn commands() -> Vec<CommandSpec> {
    type Run = fn(&mut Session, &Value) -> Result<Value>;
    let shape = |id, label, run: Run| CommandSpec {
        id,
        label,
        menu: &["Sequence", "Auto Reframe Sequence"],
        shortcut: None,
        params: r#"{"motion":"slower|default|faster"?,"name":str?,"wait":bool?}"#,
        enabled: can_reframe,
        run,
        journal: true,
        named: NamedKeys::NONE,
    };
    fn with(s: &mut Session, p: &Value, aspect: &str) -> Result<Value> {
        let mut p = if p.is_object() { p.clone() } else { json!({}) };
        p["aspect"] = json!(aspect);
        begin(s, &p)
    }
    vec![
        CommandSpec {
            menu: &[],
            params: r#"{"aspect":"9:16|1:1|4:5|16:9|…"|"width":n,"height":n,"motion":"slower|default|faster"=default,"name":str?,"wait":bool?}"#,
            ..shape("sequence.autoReframe", "Auto Reframe Sequence", begin)
        },
        shape("sequence.autoReframe.vertical", "Vertical 9:16", |s, p| with(s, p, "9:16")),
        shape("sequence.autoReframe.portrait", "Portrait 4:5", |s, p| with(s, p, "4:5")),
        shape("sequence.autoReframe.square", "Square 1:1", |s, p| with(s, p, "1:1")),
        shape("sequence.autoReframe.wide", "Horizontal 16:9", |s, p| with(s, p, "16:9")),
    ]
}

fn can_reframe(s: &Session) -> std::result::Result<(), String> {
    has_seq(s)?;
    if s.media_search.viewer.is_none() { Err("following the subject needs the Mac app".into()) } else { Ok(()) }
}
