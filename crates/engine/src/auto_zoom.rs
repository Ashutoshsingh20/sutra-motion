//! Automatic and hand-placed zooms on a clip, as ordinary Motion keyframes.
//!
//! [`plan`] decides where to zoom from a recording's pointer track. This module shows the result
//! as proposals the user accepts or rejects one by one, and writes accepted ones as Position and
//! Scale keyframes of the clip's Motion effect, where they are edited like any other keyframe.
//!
//! | command | does |
//! |---|---|
//! | `zoom.settings` | get / set how zooms are suggested (kept in the preferences) |
//! | `zoom.suggest` | propose zooms for a clip whose recording has a pointer track |
//! | `zoom.proposals` | the proposals waiting for an answer |
//! | `zoom.accept` / `zoom.reject` | one proposal, or all of them |
//! | `zoom.auto` | suggest and apply in one step |
//! | `zoom.add` | a zoom at the playhead, on any clip with a picture |
//!
//! A zoom scales the picture about a point and keeps the picture's own rectangle filled, so it
//! never shows more of the frame's background than the clip did before: the view it moves to is
//! always inside the picture ([`plan::view_center`]), and Position and Scale move together with
//! the same easing, so every frame between two keyframes is inside it too.

pub mod plan;

use filmcraft_geom::Vec2;
use filmcraft_project::{ClipId, Interpolation, Keyframe, Param, ParamValue, Sequence, TrackItem, par_ratio, sane_par};
use filmcraft_time::{TICKS_PER_SECOND, Tick};
use serde::Serialize;
use serde_json::{Value, json};

use crate::capture::click_track::{self, ClickTrack};
use crate::commands::{CommandSpec, always, bad, bool_p, clip_p, f64_p, has_seq, str_p, time_p, u64_p};
use crate::{EngineError, Result, Session};
use plan::{Easing, Options, Segment};

const TICKS_PER_US: i64 = TICKS_PER_SECOND / 1_000_000;

fn tick(us: i64) -> Tick {
    Tick(us.saturating_mul(TICKS_PER_US))
}
fn micros(t: Tick) -> i64 {
    t.0.div_euclid(TICKS_PER_US)
}

// ------------------------------------------------------------------------------------- proposals

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Proposal {
    pub id: u64,
    pub clip: ClipId,
    pub segment: Segment,
}

/// Suggested zooms waiting for an answer (session state, not saved).
#[derive(Clone, Debug, Default)]
pub struct Proposals {
    pub list: Vec<Proposal>,
    next: u64,
    /// `Session::document_epoch` they were made in.
    epoch: u64,
}

impl Proposals {
    /// The waiting proposals, unless another project was opened since.
    pub fn current(&self, epoch: u64) -> &[Proposal] {
        if self.epoch == epoch { &self.list } else { &[] }
    }
}

// ------------------------------------------------------------------------------------- the clip

/// The clip a zoom command works on: `clip`, else the selected clip with a picture, else the top
/// one under the playhead.
fn target_clip(s: &Session, p: &Value, cmd: &str) -> Result<ClipId> {
    let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let is_video = |id: ClipId| seq.video_tracks.iter().any(|t| t.item(id).is_some());
    if p.get("clip").is_some_and(|v| !v.is_null()) {
        let id = clip_p(p, "clip").ok_or_else(|| bad(cmd, "`clip` must be a clip id"))?;
        return if is_video(id) { Ok(id) } else { Err(bad(cmd, "no such video clip in the open sequence")) };
    }
    if let Some(id) = s.state.selection.iter().copied().find(|id| is_video(*id)) {
        return Ok(id);
    }
    let at = s.playhead();
    seq.video_tracks
        .iter()
        .rev()
        .flat_map(|t| &t.items)
        .find(|i| i.start <= at && at < i.end())
        .map(|i| i.id)
        .ok_or_else(|| bad(cmd, "select a video clip, or put the playhead over one"))
}

struct Clip {
    item: TrackItem,
    /// The picture's size in pixels.
    size: (f64, f64),
    geometry: Geometry,
}

/// How the clip's picture sits in the frame, for [`Geometry::zoomed`].
#[derive(Clone, Copy, Debug)]
struct Geometry {
    /// Source pixels to sequence pixels besides the Scale parameter (Scale to Frame Size, pixel
    /// aspect ratios).
    unit: Vec2,
    size: (f64, f64),
    frame: (f64, f64),
}

/// The Motion values of a clip at one time.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Pose {
    position: Vec2,
    /// Percent: width, height.
    scale: Vec2,
    anchor: Vec2,
    rotation: f64,
}

impl Geometry {
    fn new(seq: &Sequence, item: &TrackItem, size: (u32, u32), par: Option<(u32, u32)>) -> std::result::Result<Self, String> {
        let (sw, sh) = (f64::from(seq.settings.width), f64::from(seq.settings.height));
        let (w, h) = (f64::from(size.0), f64::from(size.1));
        if w < 2.0 || h < 2.0 {
            return Err("this clip has no picture".into());
        }
        let frame_par = sane_par(seq.settings.par);
        let (p, q) = (par_ratio(par.map_or(frame_par, sane_par)), par_ratio(frame_par));
        let rotated = item.effect("motion").and_then(|m| m.param("rotation")).is_some_and(|r| r.is_animated() || r.f64_at(Tick::ZERO) != 0.0);
        if rotated && (p - q).abs() > 1e-9 {
            return Err("a rotated clip whose pixels are not the sequence's shape cannot be zoomed: reset Rotation first".into());
        }
        let fit = if item.scale_to_frame { (sw * q / (w * p)).min(sh / h) } else { 1.0 };
        Ok(Self { unit: Vec2::new(fit * p / q, fit), size: (w, h), frame: (sw, sh) })
    }

    fn pose(&self, item: &TrackItem, at: Tick) -> Pose {
        let motion = item.effect("motion");
        let point = |id: &str, auto: Vec2| match motion.and_then(|m| m.param(id)).map(|p| p.vec2_at(at)) {
            Some(v) if !v.x.is_nan() && !v.y.is_nan() => v,
            _ => auto,
        };
        let number = |id: &str, d: f64| motion.and_then(|m| m.param(id)).map_or(d, |p| p.f64_at(at));
        let height = number("scale", 100.0);
        let width = if uniform(item) { height } else { number("scale_width", 100.0) };
        Pose {
            position: point("position", Vec2::new(self.frame.0 / 2.0, self.frame.1 / 2.0)),
            scale: Vec2::new(width, height),
            anchor: point("anchor", Vec2::new(self.size.0 / 2.0, self.size.1 / 2.0)),
            rotation: number("rotation", 0.0),
        }
    }

    /// `pose` magnified `depth` times so that the picture's point `center` lies where the middle
    /// of the picture was. With the view around `center` inside the picture, the zoomed picture
    /// covers everything it covered before.
    fn zoomed(&self, pose: Pose, depth: f64, center: (f64, f64)) -> Pose {
        let (sin, cos) = pose.rotation.to_radians().sin_cos();
        // the picture's offset from its anchor in sequence pixels
        let place = |v: Vec2, k: f64| {
            let x = (v.x - pose.anchor.x) * pose.scale.x / 100.0 * self.unit.x * k;
            let y = (v.y - pose.anchor.y) * pose.scale.y / 100.0 * self.unit.y * k;
            Vec2::new(x * cos - y * sin, x * sin + y * cos)
        };
        let middle = place(Vec2::new(self.size.0 / 2.0, self.size.1 / 2.0), 1.0);
        let focus = place(Vec2::new(center.0, center.1), depth);
        Pose { position: Vec2::new(pose.position.x + middle.x - focus.x, pose.position.y + middle.y - focus.y), scale: pose.scale * depth, ..pose }
    }
}

fn uniform(item: &TrackItem) -> bool {
    item.effect("motion").and_then(|m| m.param("uniform_scale")).and_then(|p| p.value.as_bool()).unwrap_or(true)
}

fn clip_of(s: &Session, id: ClipId, cmd: &str) -> Result<Clip> {
    let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let (track, item) = seq.find_item(id).ok_or(filmcraft_edit::EditError::NoItem(id))?;
    if seq.video_tracks.iter().any(|t| t.id == track && t.locked) {
        return Err(bad(cmd, "the clip's track is locked"));
    }
    let size = s.project.source_size(item.item).ok_or_else(|| bad(cmd, "this clip has no picture"))?;
    let geometry = Geometry::new(seq, item, size, s.project.source_par(item.item)).map_err(|e| bad(cmd, e))?;
    Ok(Clip { item: item.clone(), size: geometry.size, geometry })
}

/// Zooming is animation of these: a clip animated by hand there keeps its animation.
const ANIMATED: [&str; 3] = ["position", "scale", "scale_width"];

/// Why `segment` cannot be written onto `item` as it stands.
fn occupied(item: &TrackItem, segment: &Segment) -> Option<String> {
    let (from, to) = (tick(segment.start), tick(segment.end));
    let motion = item.effect("motion")?;
    for id in ANIMATED {
        let Some(p) = motion.param(id) else { continue };
        if p.keyframes.iter().any(|k| k.time > from && k.time < to) || (p.is_animated() && p.value_at(from) != p.value_at(to)) {
            return Some("Motion is already animated there: move or delete those keyframes first".into());
        }
    }
    None
}

/// Write `segment` onto `item` as Position and Scale keyframes.
fn write(item: &mut TrackItem, geometry: &Geometry, segment: &Segment) -> std::result::Result<(), String> {
    if let Some(why) = occupied(item, segment) {
        return Err(why);
    }
    let base = geometry.pose(item, tick(segment.start));
    if !(base.scale.x > 0.0 && base.scale.y > 0.0) {
        return Err("the clip's Scale is zero".into());
    }
    let poses: Vec<(Tick, Pose)> =
        plan::views(segment).into_iter().map(|(t, depth, center)| (tick(t), center.map_or(base, |c| geometry.zoomed(base, depth, c)))).collect();
    if poses.iter().any(|(_, p)| p.scale.x > 10_000.0 || p.scale.y > 10_000.0) {
        return Err("the zoom would exceed the largest Scale (10,000 %)".into());
    }
    let uniform = uniform(item);
    let count = poses.len();
    let motion = item.effect_mut("motion").ok_or("the clip has no Motion effect")?;
    if !motion.enabled {
        return Err("the clip's Motion effect is switched off".into());
    }
    let mut put = |id: &str, value: &dyn Fn(&Pose) -> ParamValue| {
        let param = motion.params.entry(id.to_string()).or_insert_with(|| Param::new(value(&base)));
        for (i, (t, pose)) in poses.iter().enumerate() {
            param.put_keyframe(*t, value(pose));
            if let Ok(k) = param.keyframes.binary_search_by_key(t, |k| k.time)
                && let Some(k) = param.keyframes.get_mut(k)
            {
                ease(k, segment.easing, i + 1 == count);
            }
        }
    };
    put("position", &|p| ParamValue::Vec2(p.position));
    put("scale", &|p| ParamValue::Float(p.scale.y));
    if !uniform {
        put("scale_width", &|p| ParamValue::Float(p.scale.x));
    }
    Ok(())
}

fn ease(k: &mut Keyframe, easing: Easing, last: bool) {
    let (leave, arrive) = match easing {
        Easing::Linear => {
            k.interp = Interpolation::Linear;
            return;
        }
        Easing::Smooth => (0.45, 0.45),
        Easing::Snappy => (0.12, 0.8),
    };
    // the last keyframe eases in; what follows it is not this zoom's business
    k.interp = if last { Interpolation::EaseIn } else { Interpolation::Bezier };
    (k.out_influence, k.in_influence) = (leave, arrive);
}

// ------------------------------------------------------------------------------------- suggesting

/// The pointer track saved beside a clip's movie.
fn track_of(s: &Session, clip: &Clip, cmd: &str) -> Result<ClickTrack> {
    let none = "this clip has no pointer track: record with “Save pointer track” on, or add zooms by hand";
    let (_, media, _) = s.project.resolve_media(clip.item.item).ok_or_else(|| bad(cmd, none))?;
    let filmcraft_project::MediaRef::File { path } = &media.media else { return Err(bad(cmd, none)) };
    let sidecar = click_track::sidecar_path(path);
    if s.services.file_size(&sidecar).is_err() {
        return Err(bad(cmd, none));
    }
    let bytes = s.services.read_file_bounded(&sidecar, click_track::MAX_BYTES).map_err(|e| bad(cmd, format!("{sidecar}: {e}")))?;
    ClickTrack::parse(&bytes).map_err(|e| bad(cmd, format!("{sidecar}: {e}")))
}

/// Whether `clip` has a pointer track to suggest zooms from (for the UI's enablement).
pub fn has_track(s: &Session, clip: ClipId) -> bool {
    clip_of(s, clip, "zoom").is_ok_and(|c| {
        s.project.resolve_media(c.item.item).is_some_and(|(_, m, _)| match &m.media {
            filmcraft_project::MediaRef::File { path } => s.services.file_size(&click_track::sidecar_path(path)).is_ok(),
            _ => false,
        })
    })
}

/// The options of a command: the saved ones with `p`'s changes, checked.
fn options(s: &Session, p: &Value, cmd: &str) -> Result<Options> {
    let mut o = s.prefs.capture.zoom;
    for (key, slot) in
        [("sensitivity", &mut o.sensitivity), ("depth", &mut o.depth), ("hold", &mut o.hold), ("ease", &mut o.ease), ("cooldown", &mut o.cooldown)]
    {
        if let Some(v) = f64_p(p, key) {
            *slot = v;
        }
    }
    if let Some(v) = str_p(p, "easing") {
        o.easing = Easing::from_id(v).ok_or_else(|| bad(cmd, format!("unknown easing `{v}`")))?;
    }
    if let Some(v) = bool_p(p, "clicks") {
        o.clicks = v;
    }
    if let Some(v) = bool_p(p, "dwell") {
        o.dwell = v;
    }
    Ok(o.sane())
}

/// `o` for a clip playing at `speed`: its times are timeline seconds, a plan's are the recording's.
fn at_speed(mut o: Options, speed: f64) -> Options {
    let k = if speed.is_finite() && speed != 0.0 { speed.abs() } else { 1.0 };
    (o.hold, o.ease, o.cooldown) = (o.hold * k, o.ease * k, o.cooldown * k);
    o
}

/// The media times the clip shows, in microseconds.
fn shown(item: &TrackItem) -> (i64, i64) {
    (micros(item.source_in), micros(item.source_out()))
}

/// `segment` moved `by` microseconds later.
fn shifted(mut segment: Segment, by: i64) -> Segment {
    segment.start += by;
    segment.end += by;
    for stop in &mut segment.stops {
        stop.at += by;
    }
    segment
}

/// The zooms suggested for `clip`, where Motion is not animated already, and how many were left out
/// because it is. Only the part of the recording the clip shows counts: a click that was trimmed
/// away neither gets a zoom nor joins one.
fn suggestions(s: &Session, id: ClipId, o: Options, cmd: &str) -> Result<(Vec<Segment>, usize)> {
    let clip = clip_of(s, id, cmd)?;
    let mut track = track_of(s, &clip, cmd)?;
    // the track's pixels are the recording's; a relinked, resized copy keeps its proportions
    let (kx, ky) = (clip.size.0 / f64::from(track.width), clip.size.1 / f64::from(track.height));
    for c in &mut track.clicks {
        (c.x, c.y) = (c.x * kx, c.y * ky);
    }
    for p in &mut track.samples {
        (p.1, p.2) = (p.1 * kx, p.2 * ky);
    }
    (track.width, track.height) = (clip.size.0 as u32, clip.size.1 as u32);
    let (from, to) = shown(&clip.item);
    let from = from.max(0);
    let all = plan::plan(&track.window(from, to), at_speed(o, clip.item.speed));
    let (free, taken): (Vec<_>, Vec<_>) = all.into_iter().map(|z| shifted(z, from)).partition(|z| occupied(&clip.item, z).is_none());
    Ok((free, taken.len()))
}

fn proposal_json(s: &Session, p: &Proposal) -> Value {
    let item = s.active_sequence().and_then(|q| q.find_item(p.clip)).map(|(_, i)| i);
    let first = p.segment.stops.first().copied();
    // where the zoom has settled, on the timeline
    let at = item.zip(first).map(|(i, f)| {
        let k = if i.speed == 0.0 { 1.0 } else { i.speed.abs() };
        let media = (tick(f.at) - i.source_in).0 as f64 / k;
        let t = if i.reverse { i.end() - Tick(media as i64) } else { i.start + Tick(media as i64) };
        t.clamp(i.start, (i.end() - Tick(1)).max(i.start))
    });
    json!({
        "proposal": p.id,
        "clip": p.clip.0,
        "time": at.map(|t| t.0),
        "startSeconds": p.segment.start as f64 / 1e6,
        "endSeconds": p.segment.end as f64 / 1e6,
        "depth": p.segment.depth,
        "stops": p.segment.stops,
        "reason": p.segment.reason,
        "label": p.segment.reason.label(),
    })
}

fn proposals_json(s: &Session) -> Value {
    s.capture.zooms.current(s.document_epoch).iter().map(|p| proposal_json(s, p)).collect()
}

// ------------------------------------------------------------------------------------- commands

fn settings(s: &mut Session, p: &Value) -> Result<Value> {
    let o = options(s, p, "zoom.settings")?;
    if o != s.prefs.capture.zoom {
        let mut prefs = s.prefs.clone();
        prefs.capture.zoom = o;
        s.set_prefs(prefs).map_err(|e| EngineError::Other(format!("saving preferences: {e}")))?;
    }
    Ok(json!({"settings": o}))
}

fn suggest(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "zoom.suggest";
    let clip = target_clip(s, p, CMD)?;
    let o = options(s, p, CMD)?;
    let (segments, taken) = suggestions(s, clip, o, CMD)?;
    let epoch = s.document_epoch;
    let z = &mut s.capture.zooms;
    z.epoch = epoch;
    z.list = segments
        .into_iter()
        .map(|segment| {
            z.next += 1;
            Proposal { id: z.next, clip, segment }
        })
        .collect();
    Ok(json!({"clip": clip.0, "proposals": proposals_json(s), "alreadyAnimated": taken}))
}

/// Write `segments` onto `clip` in one undo step.
fn apply(s: &mut Session, clip: ClipId, segments: &[Segment], label: &str, cmd: &str) -> Result<()> {
    let geometry = clip_of(s, clip, cmd)?.geometry;
    s.edit_sequence(label, |q, _, _| {
        let (_, item) = q.find_item_mut(clip).ok_or(filmcraft_edit::EditError::NoItem(clip))?;
        for segment in segments {
            write(item, &geometry, segment).map_err(|e| bad(cmd, e))?;
        }
        Ok(())
    })
}

/// The proposals `p` names: `proposal`, or every one with `all`.
fn named(s: &Session, p: &Value, cmd: &str) -> Result<Vec<Proposal>> {
    let list = s.capture.zooms.current(s.document_epoch);
    if bool_p(p, "all").unwrap_or(false) {
        return Ok(list.to_vec());
    }
    let id = u64_p(p, "proposal").ok_or_else(|| bad(cmd, "need `proposal` or `all`"))?;
    list.iter().find(|x| x.id == id).map(|x| vec![x.clone()]).ok_or_else(|| bad(cmd, format!("no proposal {id} is waiting")))
}

fn forget(s: &mut Session, done: &[Proposal]) {
    s.capture.zooms.list.retain(|x| !done.iter().any(|d| d.id == x.id));
}

fn accept(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "zoom.accept";
    let chosen = named(s, p, CMD)?;
    let Some(first) = chosen.first() else { return Err(bad(CMD, "no proposals are waiting")) };
    // proposals are always of one clip: `zoom.suggest` replaces the list
    let (clip, segments) = (first.clip, chosen.iter().map(|c| c.segment.clone()).collect::<Vec<_>>());
    apply(s, clip, &segments, if segments.len() == 1 { "Apply Zoom" } else { "Apply Zooms" }, CMD)?;
    forget(s, &chosen);
    Ok(json!({"clip": clip.0, "applied": segments.len(), "proposals": proposals_json(s)}))
}

fn reject(s: &mut Session, p: &Value) -> Result<Value> {
    let chosen = named(s, p, "zoom.reject")?;
    forget(s, &chosen);
    Ok(json!({"rejected": chosen.len(), "proposals": proposals_json(s)}))
}

fn auto(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "zoom.auto";
    let clip = target_clip(s, p, CMD)?;
    let o = options(s, p, CMD)?;
    let (segments, taken) = suggestions(s, clip, o, CMD)?;
    if !segments.is_empty() {
        apply(s, clip, &segments, "Auto Zoom", CMD)?;
    }
    s.capture.zooms.list.clear();
    Ok(json!({"clip": clip.0, "applied": segments.len(), "alreadyAnimated": taken}))
}

fn add(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "zoom.add";
    let id = target_clip(s, p, CMD)?;
    let o = options(s, p, CMD)?;
    let clip = clip_of(s, id, CMD)?;
    let at = time_p(s, p, "").unwrap_or(s.playhead());
    if at < clip.item.start || at >= clip.item.end() {
        return Err(bad(CMD, "the playhead is not over that clip"));
    }
    let (from, to) = shown(&clip.item);
    let t = micros(clip.item.effect_time_at(at));
    // `x`, `y`: picture pixels; else where the pointer was, else the middle
    let pointer = || {
        let track = track_of(s, &clip, CMD).ok()?;
        let (x, y) = track.position_at(t)?;
        Some((x * clip.size.0 / f64::from(track.width), y * clip.size.1 / f64::from(track.height)))
    };
    let (x, y) = match (f64_p(p, "x"), f64_p(p, "y")) {
        (Some(x), Some(y)) if x.is_finite() && y.is_finite() => (x, y),
        (None, None) => pointer().unwrap_or((clip.size.0 / 2.0, clip.size.1 / 2.0)),
        _ => return Err(bad(CMD, "give both `x` and `y`, or neither")),
    };
    let segment =
        plan::manual(t - from, x, y, clip.size, to - from, at_speed(o, clip.item.speed)).ok_or_else(|| bad(CMD, "the clip is too short for a zoom"))?;
    let segment = shifted(segment, from);
    apply(s, id, std::slice::from_ref(&segment), "Add Zoom", CMD)?;
    Ok(json!({"clip": id.0, "startSeconds": segment.start as f64 / 1e6, "endSeconds": segment.end as f64 / 1e6, "stops": segment.stops}))
}

/// The picture size of the clip `zoom.add` would work on, for a frontend that offers places on it.
pub fn target_size(s: &Session) -> Option<(f64, f64)> {
    let id = target_clip(s, &Value::Null, "zoom.add").ok()?;
    clip_of(s, id, "zoom.add").ok().map(|c| c.size)
}

fn has_proposals(s: &Session) -> std::result::Result<(), String> {
    if s.capture.zooms.current(s.document_epoch).is_empty() { Err("no zooms are suggested".into()) } else { Ok(()) }
}

type Enabled = fn(&Session) -> std::result::Result<(), String>;
type Run = fn(&mut Session, &Value) -> Result<Value>;

fn spec(id: &'static str, label: &'static str, params: &'static str, enabled: Enabled, run: Run, journal: bool) -> CommandSpec {
    CommandSpec { id, label, menu: &[], shortcut: None, params, enabled, run, journal, named: crate::commands::NamedKeys::NONE }
}

pub fn commands() -> Vec<CommandSpec> {
    vec![
        spec(
            "zoom.settings",
            "Auto Zoom Settings",
            r#"{"sensitivity":0..1?,"depth":1.1..6?,"hold":seconds?,"ease":seconds?,"easing":"smooth|snappy|linear"?,"cooldown":seconds?,"clicks":bool?,"dwell":bool?}"#,
            always,
            settings,
            true,
        ),
        spec(
            "zoom.suggest",
            "Suggest Zooms",
            r#"{"clip":id?,"sensitivity":0..1?,"depth":1.1..6?,"hold":seconds?,"ease":seconds?,"easing":str?,"cooldown":seconds?,"clicks":bool?,"dwell":bool?}"#,
            has_seq,
            suggest,
            true,
        ),
        spec("zoom.proposals", "List Suggested Zooms", "{}", always, |s, _| Ok(json!({"proposals": proposals_json(s)})), false),
        spec("zoom.accept", "Accept Suggested Zoom", r#"{"proposal":n}|{"all":true}"#, has_proposals, accept, true),
        spec("zoom.reject", "Reject Suggested Zoom", r#"{"proposal":n}|{"all":true}"#, has_proposals, reject, true),
        spec(
            "zoom.auto",
            "Auto Zoom",
            r#"{"clip":id?,"sensitivity":0..1?,"depth":1.1..6?,"hold":seconds?,"ease":seconds?,"easing":str?,"cooldown":seconds?,"clicks":bool?,"dwell":bool?}"#,
            has_seq,
            auto,
            true,
        ),
        spec(
            "zoom.add",
            "Add Zoom at Playhead",
            r#"{"clip":id?,"time":ticks?,"x":px?,"y":px?,"depth":1.1..6?,"hold":seconds?,"ease":seconds?,"easing":str?}"#,
            has_seq,
            add,
            true,
        ),
    ]
}
