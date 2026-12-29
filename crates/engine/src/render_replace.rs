//! Clip ▸ **Render and Replace…** (`clip.renderAndReplace`) and **Restore Unrendered**
//! (`clip.restoreUnrendered`).
//!
//! Each selected video clip is rendered alone, with its effects, Motion, Opacity, speed and masks,
//! to a movie the size and rate of the sequence, and that file takes its place. The blend mode is
//! not rendered in (it needs the tracks below): the new clip keeps it. Sound is not touched: linked
//! audio clips stay as they are and stay linked.
//!
//! - The job works on a copy of the project. The timeline changes once, when every file is
//!   complete, in one undo step; a cancelled or failed job changes nothing and leaves no file.
//! - A clip that was edited while it rendered is not replaced. One that only moved is.
//! - The clip as it was is kept with the project ([`filmcraft_project::RenderedClip`]), keyed by
//!   the file's item. Restoring puts back that exact clip; if the rendered clip was trimmed or cut
//!   since, the original comes back trimmed the same way.
//! - Handles are material before and after the clip, as far as its media goes. Transitions on the
//!   clip get the length they need whatever the setting, so they look as before.

use std::sync::{Arc, Mutex, PoisonError};

use filmcraft_edit::{Edge, EditCtx, TrimMode};
use filmcraft_export::{ExportSettings, Format};
use filmcraft_project::{ClipId, ItemId, ItemKind, Project, RenderedClip, Track, TrackItem, TrackKind};
use filmcraft_time::{FrameRate, Tick, TimeRange};
use serde_json::{Value, json};

use crate::commands::{CommandSpec, bad, bool_p, clips_p, has_seq, str_p};
use crate::proxies::{ReservedOutput, reserve_unique_path};
use crate::{EngineError, Result, Session};

const CMD: &str = "clip.renderAndReplace";
const RESTORE: &str = "clip.restoreUnrendered";
/// Longest handle, in frames.
pub const MAX_HANDLES: i64 = 1000;
/// Folder of rendered files, beside the project.
const FOLDER: &str = "Rendered Clips";

/// A file format for rendered clips.
#[derive(Clone, Copy, Debug)]
pub struct Preset {
    pub id: &'static str,
    pub label: &'static str,
    prores: &'static str,
    /// Whether the file can hold transparency.
    alpha: bool,
}

/// The formats offered; `auto` picks between the two after it.
pub const PRESETS: [Preset; 5] = [
    Preset { id: "auto", label: "Automatic (keeps transparency)", prores: "", alpha: true },
    Preset { id: "prores_4444", label: "ProRes 4444 (transparency)", prores: "4444", alpha: true },
    Preset { id: "prores_hq", label: "ProRes 422 HQ (no transparency)", prores: "hq", alpha: false },
    Preset { id: "prores_4444xq", label: "ProRes 4444 XQ (transparency)", prores: "4444xq", alpha: true },
    Preset { id: "prores_lt", label: "ProRes 422 LT (no transparency, smaller)", prores: "lt", alpha: false },
];

pub(crate) fn commands() -> Vec<CommandSpec> {
    let spec = |id, label, params, enabled, run| CommandSpec {
        id,
        label,
        menu: &["Clip"],
        shortcut: None,
        params,
        enabled,
        run,
        journal: true,
        named: crate::commands::NamedKeys::NONE,
    };
    vec![
        spec(
            CMD,
            "Render and Replace…",
            r#"{"clips":[id]?,"preset":"auto"|"prores_4444"|"prores_hq"|"prores_4444xq"|"prores_lt"?,"handles":frames=0?,"folder":str?,"wait":bool=false}"#,
            has_video_selection,
            render_and_replace,
        ),
        spec(RESTORE, "Restore Unrendered", r#"{"clips":[id]?}"#, has_rendered_selection, restore),
    ]
}

fn has_video_selection(s: &Session) -> std::result::Result<(), String> {
    has_seq(s)?;
    let q = s.active_sequence().ok_or("no sequence is open")?;
    let any = s.state.selection.iter().any(|c| q.find_item(*c).is_some_and(|(t, _)| q.track(t).is_some_and(|t| t.kind == TrackKind::Video)));
    if any { Ok(()) } else { Err("select a video clip in the timeline".into()) }
}

fn has_rendered_selection(s: &Session) -> std::result::Result<(), String> {
    has_seq(s)?;
    let q = s.active_sequence().ok_or("no sequence is open")?;
    let any = s.state.selection.iter().any(|c| q.find_item(*c).is_some_and(|(_, i)| s.project.rendered.contains_key(&i.item)));
    if any { Ok(()) } else { Err("select a clip made with Render and Replace".into()) }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn other(m: impl Into<String>) -> EngineError {
    EngineError::Other(m.into())
}

/// One clip to render: the project it renders from and where its file belongs.
struct Work {
    clip: ClipId,
    original: TrackItem,
    /// The copy of the project in which only this clip shows.
    project: Arc<Project>,
    /// The sequence time (in the copy) the file covers.
    range: TimeRange,
    /// Where the file starts on the real timeline, relative to the clip's start.
    lead: Tick,
    settings: ExportSettings,
}

/// A finished file, removed again unless it is put on the timeline.
struct Rendered {
    clip: ClipId,
    original: TrackItem,
    lead: Tick,
    output: ReservedOutput,
}

/// A running Render and Replace; applied by [`poll`] when it finishes.
pub struct PendingRender {
    pub job: u64,
    pub seq: ItemId,
    outputs: Arc<Mutex<Vec<Rendered>>>,
    /// `Session::document_epoch` when the job started: ids mean something else in another project.
    epoch: u64,
    /// The size, rate and colour the files were rendered for.
    shape: Shape,
}

type Shape = (u32, u32, FrameRate, (u32, u32), filmcraft_color::WorkingSpace, bool);

fn shape(q: &filmcraft_project::Sequence) -> Shape {
    let s = &q.settings;
    (s.width, s.height, s.frame_rate, filmcraft_project::sane_par(s.par), s.color.working, s.color.wide_gamut)
}

/// Whether every pixel of the clip is certain to be opaque. Anything that could let the tracks
/// below through (masks, moves, keys, graphics, nests) answers no.
fn opaque(p: &Project, q: &filmcraft_project::Sequence, it: &TrackItem) -> bool {
    let Some((_, media, _)) = p.resolve_media(it.item) else { return false };
    if media.info.video.as_ref().is_none_or(|v| v.has_alpha) {
        return false;
    }
    let steady = |id: &str| it.effect(id).is_none_or(|e| e.masks.is_empty() && e.params.values().all(|p| p.keyframes.is_empty()));
    if !steady("motion") || !steady("opacity") {
        return false;
    }
    let full = it.effect("opacity").is_none_or(|e| !e.enabled || e.f64_at("opacity", Tick::ZERO) >= 100.0);
    // colour corrections change no alpha; every other effect may
    let plain = it.effects.iter().filter(|e| e.enabled).all(|e| e.def().is_some_and(|d| d.intrinsic || d.category == ["Video Effects", "Color Correction"]));
    let Some((w, h)) = p.source_size(it.item) else { return false };
    let m = filmcraft_render::motion_matrix(q, it, (w, h), filmcraft_render::source_par(p, it.item), it.effect_time_at(it.start));
    let (x0, y0) = (m.e, m.f);
    let (x1, y1) = (m.a * w as f64 + m.e, m.d * h as f64 + m.f);
    let covers = m.b == 0.0 && m.c == 0.0 && x0 <= 0.0 && y0 <= 0.0 && x1 >= q.settings.width as f64 && y1 >= q.settings.height as f64;
    full && plain && covers
}

/// Effects that draw the sequence's time: the picture depends on where the clip stands.
fn shows_time(it: &TrackItem) -> bool {
    it.effects.iter().any(|e| e.enabled && e.effect.contains("timecode"))
}

/// Prepare one clip: a copy of the project that shows only this clip, with its handles as separate
/// pieces beside it, so the clip itself is rendered exactly as it stands.
fn prepare(s: &Session, seq_id: ItemId, clip: ClipId, handles: i64, preset: Preset) -> Result<Work> {
    let q = s.project.sequence(seq_id).ok_or(EngineError::NoSequence)?;
    let (tid, it) = q.find_item(clip).ok_or(filmcraft_edit::EditError::NoItem(clip))?;
    let track = q.track(tid).ok_or(EngineError::NoSequence)?;
    let name = &it.name;
    if track.locked {
        return Err(other(format!("{name} is on a locked track")));
    }
    match s.project.item(it.item).map(|i| &i.kind) {
        None => return Err(other(format!("{name} has lost its media"))),
        Some(ItemKind::AdjustmentLayer { .. }) => {
            return Err(other(format!("{name} is an adjustment layer: it has no picture of its own. Nest it with the clips below, then render the nest")));
        }
        Some(_) => {}
    }
    if s.project.resolve_media(it.item).is_some_and(|(root, m, _)| m.offline || s.media.offline_status(root).is_some()) {
        return Err(other(format!("{name} is offline; link its media first")));
    }
    let rate = q.settings.frame_rate;
    let fd = rate.frame_duration();
    // the material the transitions on this clip show beyond its edges
    let head_need = track.transitions.iter().filter(|t| t.to == Some(clip)).map(|t| it.start - t.start).max().unwrap_or_default();
    let tail_need = track.transitions.iter().filter(|t| t.from == Some(clip)).map(|t| t.end() - it.end()).max().unwrap_or_default();
    let want = Tick(fd.0 * handles);
    let snapshot = s.project.clone();
    let media = s.media.clone();
    let durations = |id: ItemId| crate::media_duration(&snapshot, &media, id);
    let starts = |id: ItemId| crate::media_start(&snapshot, id);
    let mut next = u64::MAX / 2;
    let ctx = EditCtx { next_id: &mut next, media_duration: &durations, media_start: &starts, min_duration: fd };
    let whole = |t: Tick| Tick(t.0.max(0) / fd.0 * fd.0);
    // as far as the media goes; a transition may show more (it repeats the last frame, as it did)
    let room = |edge: Edge, d: Tick| filmcraft_edit::clamp_trim(q, clip, edge, TrimMode::Ripple, d, &ctx).unwrap_or(Tick::ZERO);
    let mut head = whole(-room(Edge::In, -want)).max(head_need);
    let tail = whole(room(Edge::Out, want)).max(tail_need);
    let floor = |t: Tick| rate.tick_of(rate.frame_at(t));
    if shows_time(it) {
        // moving the clip to make room before 0 would change the time it shows
        head = head.min(it.start);
    }
    // room before the start of the timeline: the copy starts later by whole frames
    let shift = if head > it.start { rate.tick_of(rate.frame_at(head - it.start) + 1) } else { Tick::ZERO };
    let start = floor(it.start + shift - head);
    let mut end = floor(it.end() + shift + tail);
    if end < it.end() + shift + tail {
        end += fd;
    }

    let mut p = (*s.project).clone();
    let copy = p.sequence_mut(seq_id).ok_or(EngineError::NoSequence)?;
    let mut exact = it.clone();
    exact.enabled = true;
    // the blend mode stays with the clip on the timeline
    if let Some(e) = exact.effects.iter_mut().find(|e| e.effect == "opacity")
        && let Some(b) = e.params.get_mut("blend")
    {
        b.value = filmcraft_project::ParamValue::Choice(0);
    }
    exact.start += shift;
    for t in copy.all_tracks_mut() {
        // the other tracks stay for the effects that read them, but do not show
        t.enabled = false;
        for i in &mut t.items {
            i.start += shift;
        }
        for x in &mut t.transitions {
            x.start += shift;
        }
    }
    let pieces = [
        (exact.start > start).then(|| {
            let mut i = exact.clone();
            filmcraft_edit::move_edge(&mut i, Edge::In, start - exact.start, true);
            let past = exact.start - i.end();
            filmcraft_edit::move_edge(&mut i, Edge::Out, past, false);
            i.id = ClipId(u64::MAX / 2 + 1);
            i
        }),
        (end > exact.end()).then(|| {
            let mut i = exact.clone();
            filmcraft_edit::move_edge(&mut i, Edge::Out, end - exact.end(), false);
            filmcraft_edit::move_edge(&mut i, Edge::In, exact.duration, true);
            i.id = ClipId(u64::MAX / 2 + 2);
            i
        }),
    ];
    let lead = exact.start - start;
    let t: &mut Track = copy.track_mut(tid).ok_or(EngineError::NoSequence)?;
    t.enabled = true;
    t.transitions.clear();
    let [before, after] = pieces;
    t.items = before.into_iter().chain([exact]).chain(after).collect();

    let solid = opaque(&s.project, q, it);
    let hdr = q.settings.color.working.is_hdr();
    if hdr && !solid && preset.alpha {
        return Err(other(format!(
            "{name} may be partly transparent, and movies of an HDR sequence cannot keep transparency. Choose a format without transparency to render it over black"
        )));
    }
    let alpha = preset.alpha && !solid;
    // pixels in are pixels out: the pixel aspect is set on the imported file ([`apply`])
    let settings = ExportSettings {
        format: Format::ProRes,
        prores_profile: match (preset.prores, alpha) {
            ("", true) => "4444".into(),
            ("", false) => "hq".into(),
            (p, _) => p.into(),
        },
        alpha,
        range: Some(TimeRange::from_bounds(start, end)),
        include_audio: false,
        part_of_batch: true,
        exclusive_output: true,
        ..Default::default()
    };
    Ok(Work { clip, original: it.clone(), project: Arc::new(p), range: TimeRange::from_bounds(start, end), lead, settings })
}

/// Where rendered files go: `folder`, else Scratch Disks ▸ Captured, else a folder beside the project.
pub fn default_folder(s: &Session) -> Result<String> {
    let dir = crate::voiceover::media_dir(s, &Value::Null, FOLDER)?;
    let beside = s.path.as_deref().and_then(|x| std::path::Path::new(x).parent()).is_some_and(|d| d == std::path::Path::new(&dir));
    Ok(if beside { std::path::Path::new(&dir).join(FOLDER).to_string_lossy().into_owned() } else { dir })
}

/// A file name made from a clip's name.
fn stem(name: &str) -> String {
    let base = name.rsplit_once('.').filter(|(b, e)| !b.is_empty() && (2..=5).contains(&e.len()) && !e.contains(' ')).map_or(name, |(b, _)| b);
    let clean: String = base.chars().map(|c| if c.is_control() || r#"/\:*?"<>|"#.contains(c) { '-' } else { c }).take(80).collect();
    let clean = clean.trim_matches(|c: char| c == '.' || c.is_whitespace());
    if clean.is_empty() { "Clip".into() } else { clean.into() }
}

fn render_and_replace(s: &mut Session, p: &Value) -> Result<Value> {
    let seq_id = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let id = str_p(p, "preset").unwrap_or("auto");
    let preset = *PRESETS.iter().find(|x| x.id == id).ok_or_else(|| bad(CMD, format!("unknown preset `{id}`")))?;
    let handles = p.get("handles").and_then(Value::as_i64).unwrap_or(0);
    if !(0..=MAX_HANDLES).contains(&handles) {
        return Err(bad(CMD, format!("`handles` must be from 0 to {MAX_HANDLES} frames")));
    }
    if s.render_jobs.iter().any(|j| j.seq == seq_id) {
        return Err(other("Render and Replace is already running on this sequence"));
    }
    let mut clips: Vec<ClipId> = Vec::new();
    for c in clips_p(s, p) {
        if q.find_item(c).and_then(|(t, _)| q.track(t)).is_some_and(|t| t.kind == TrackKind::Video) && !clips.contains(&c) {
            clips.push(c);
        }
    }
    if clips.is_empty() {
        return Err(bad(CMD, "select a video clip"));
    }
    let shape = shape(q);
    let rate = q.settings.frame_rate;
    let work = clips.iter().map(|c| prepare(s, seq_id, *c, handles, preset)).collect::<Result<Vec<_>>>()?;
    let folder = match str_p(p, "folder").filter(|f| !f.is_empty()) {
        Some(f) => f.to_string(),
        None => default_folder(s)?,
    };
    let dir = std::path::PathBuf::from(&folder);
    let mut tasks = Vec::new();
    for w in work {
        let output = reserve_unique_path(&dir, &stem(&w.original.name), " Rendered", "mov", &[])?;
        let provider = s.media.full_res_provider(w.project.clone(), s.services.clone()).own_sources().recording();
        tasks.push((w, output, provider));
    }
    // a file without transparency of a clip that may have some shows black there
    let flattened: Vec<u64> = match (preset.alpha, s.active_sequence()) {
        (false, Some(q)) => tasks.iter().filter(|(w, ..)| !opaque(&s.project, q, &w.original)).map(|(w, ..)| w.clip.0).collect(),
        _ => Vec::new(),
    };
    let total: i64 = tasks.iter().map(|(w, ..)| rate.frame_at(w.range.duration).max(1)).sum();
    let n = tasks.len();
    let job_id = s.next_job_id();
    let job = crate::Job::new(job_id, format!("Render and Replace ({n} clip{})", if n == 1 { "" } else { "s" }), crate::JobKind::Other);
    job.progress.total.store(total as u64, std::sync::atomic::Ordering::Relaxed);
    let outputs: Arc<Mutex<Vec<Rendered>>> = Arc::default();
    let (prog, res, outs) = (job.progress.clone(), job.result.clone(), outputs.clone());
    let run = move || {
        use std::sync::atomic::Ordering;
        let t0 = web_time::Instant::now();
        let (mut done, mut bytes, mut err) = (Vec::new(), 0, None);
        for (k, (w, output, provider)) in tasks.into_iter().enumerate() {
            if prog.cancel.load(Ordering::Relaxed) {
                err = Some("cancelled".to_string());
                break;
            }
            *lock(&prog.status) = format!("{} ({} of {n})", w.original.name, k + 1);
            let settings = ExportSettings { path: output.path().to_string_lossy().into_owned(), output_file: output.file(), ..w.settings };
            match filmcraft_export::export(&w.project, seq_id, &settings, &provider, &prog) {
                Ok(r) => bytes += r.bytes,
                Err(e) => {
                    err = Some(format!("{}: {e}", w.original.name));
                    break;
                }
            }
            if let Some(o) = provider.offline_used().first() {
                err = Some(format!("{}: {} is offline", w.original.name, o.name));
                break;
            }
            done.push(Rendered { clip: w.clip, original: w.original, lead: w.lead, output });
        }
        if prog.cancel.load(Ordering::Relaxed) {
            err.get_or_insert_with(|| "cancelled".to_string());
        }
        let secs = t0.elapsed().as_secs_f64();
        let frames = prog.done.load(Ordering::Relaxed);
        let r = match err {
            Some(e) => {
                // the files made so far go with `done`
                *lock(&prog.error) = Some(e.clone());
                Err(e)
            }
            None => {
                *lock(&outs) = done;
                Ok(filmcraft_export::Report { frames, seconds: secs, bytes, render_fps: frames as f64 / secs.max(1e-6), ..Default::default() })
            }
        };
        *lock(&prog.status) = r.as_ref().map_or_else(|e| format!("{e}: nothing was changed"), |_| format!("Done in {secs:.1}s"));
        // Release: who sees it finished also sees the files
        prog.finished.store(true, Ordering::Release);
        *lock(&res) = Some(r);
    };
    let run = crate::export_tools::guard_job(job.progress.clone(), job.result.clone(), move || filmcraft_export::on_own_threads(0, run));
    s.jobs.push(job);
    s.render_jobs.push(PendingRender { job: job_id, seq: seq_id, outputs, epoch: s.document_epoch, shape });
    let mut out = json!({"job": job_id, "frames": total, "folder": folder, "flattened": flattened});
    if bool_p(p, "wait").unwrap_or(false) || cfg!(target_arch = "wasm32") {
        run();
        let i = s.render_jobs.iter().position(|j| j.job == job_id).ok_or_else(|| other("the job is gone"))?;
        let done = s.render_jobs.remove(i);
        if let Some(Err(e)) = s.jobs.iter().find(|j| j.id == job_id).and_then(|j| lock(&j.result).clone()) {
            return Err(other(e));
        }
        out["replaced"] = apply(s, done)?;
    } else {
        crate::export_tools::spawn_job(s, job_id, "filmcraft-render-replace", run)?;
    }
    Ok(out)
}

/// Put the files of finished jobs on the timeline (one undo step each). Called once per UI frame
/// from [`Session::poll_persistence`].
pub fn poll(s: &mut Session) {
    use std::sync::atomic::Ordering;
    let mut i = 0;
    while i < s.render_jobs.len() {
        let job = s.jobs.iter().find(|j| j.id == s.render_jobs[i].job);
        if !job.is_none_or(|j| j.progress.finished.load(Ordering::Acquire)) {
            i += 1;
            continue;
        }
        // cancelled after the last frame but before the files were used: they go again
        let cancelled = job.is_some_and(|j| j.progress.cancel.load(Ordering::Relaxed));
        let done = s.render_jobs.remove(i);
        if cancelled || lock(&done.outputs).is_empty() {
            continue;
        }
        match apply(s, done) {
            Ok(r) => {
                let n = r.as_array().map_or(0, Vec::len);
                s.toast(format!("Render and Replace: {n} clip{} replaced", if n == 1 { "" } else { "s" }));
            }
            Err(e) => s.error_toast(CMD, format!("Render and Replace: {e}")),
        }
    }
}

/// What must be the same for a rendered file to still show the clip: all but its place, its
/// links and its names.
fn same_picture(a: &TrackItem, b: &TrackItem) -> bool {
    let place = |i: &TrackItem| {
        let mut i = i.clone();
        i.start = Tick::ZERO;
        (i.link, i.group, i.enabled, i.name) = (None, None, true, String::new());
        (i.label, i.custom_label_color) = (a.label, a.custom_label_color);
        i.markers.clear();
        i
    };
    place(a) == place(b) && (a.start == b.start || !shows_time(a))
}

fn apply(s: &mut Session, done: PendingRender) -> Result<Value> {
    let files = std::mem::take(&mut *lock(&done.outputs));
    if done.epoch != s.document_epoch {
        return Err(other("the project was replaced; nothing was changed"));
    }
    let q = s.project.sequence(done.seq).ok_or(EngineError::NoSequence)?;
    if shape(q) != done.shape {
        return Err(other("the sequence settings changed while the clips rendered; nothing was changed"));
    }
    let rate = q.settings.frame_rate;
    let (mut good, mut changed) = (Vec::new(), Vec::new());
    for f in files {
        let now = q.find_item(f.clip).filter(|(t, i)| same_picture(i, &f.original) && q.track(*t).is_some_and(|t| !t.locked)).map(|(_, i)| i.clone());
        match now {
            Some(now) => good.push((f, now)),
            None => changed.push(f.original.name.clone()),
        }
    }
    if good.is_empty() {
        return Err(other(format!("{} changed while rendering; nothing was replaced", changed.join(", "))));
    }
    let seq_id = done.seq;
    let par = done.shape.3;
    let replaced = s.edit_group("Render and Replace", |s| {
        let mut replaced = Vec::new();
        for (f, now) in &good {
            let path = f.output.path().to_string_lossy().into_owned();
            let bin = s.project.root.parent_of(now.item);
            let item = crate::commands::import_streamed(s, &path, bin)?;
            let origin = now.start - f.lead;
            let label = now.label;
            s.edit("Render and Replace", |pr, _| {
                if let Some(m) = pr.item_mut(item).and_then(|i| i.as_media_mut())
                    && par != (1, 1)
                {
                    m.interpret.par = Some(par);
                }
                let mut new = pr
                    .make_track_item(item, TrackKind::Video, now.start, TimeRange::new(f.lead, now.duration), rate)
                    .ok_or_else(|| other(format!("{path}: no picture in the rendered file")))?;
                let size = pr.source_size(item).unwrap_or((done.shape.0, done.shape.1));
                for e in &mut new.effects {
                    filmcraft_project::resolve_auto_points(e, (done.shape.0, done.shape.1), size);
                }
                // the same clip as far as links, transitions and selections go
                new.id = now.id;
                new.duration = now.duration;
                (new.link, new.group, new.enabled) = (now.link, now.group, now.enabled);
                (new.label, new.custom_label_color) = (label, now.custom_label_color);
                let blend = now.effect("opacity").filter(|e| e.enabled).and_then(|e| e.param("blend")).cloned();
                if let (Some(b), Some(e)) = (blend, new.effects.iter_mut().find(|e| e.effect == "opacity")) {
                    e.params.insert("blend".into(), b);
                }
                new.markers = moved_markers(now, f.lead);
                pr.rendered.insert(item, RenderedClip { original: now.clone(), origin });
                let q = pr.sequence_mut(seq_id).ok_or(EngineError::NoSequence)?;
                let (_, it) = q.find_item_mut(now.id).ok_or(filmcraft_edit::EditError::NoItem(now.id))?;
                *it = new;
                Ok(())
            })?;
            replaced.push(json!({"clip": now.id.0, "item": item.0, "path": path}));
        }
        Ok(replaced)
    })?;
    // on the timeline now: the files stay
    for (mut f, _) in good {
        f.output.preserve();
    }
    if !changed.is_empty() {
        s.toast(format!("Render and Replace left {} alone: changed while rendering", changed.join(", ")));
    }
    Ok(json!(replaced))
}

/// The clip's markers at the file's media times, for a clip that plays forward at a constant speed;
/// others have none until the original is restored.
fn moved_markers(it: &TrackItem, lead: Tick) -> Vec<filmcraft_project::Marker> {
    if it.reverse || it.is_ramped() || it.frame_hold.is_some() || it.speed <= 0.0 {
        return Vec::new();
    }
    let at = |t: Tick| lead + Tick(((t - it.source_in).0 as f64 / it.speed).round() as i64);
    it.markers
        .iter()
        .cloned()
        .map(|mut m| {
            m.duration = Tick((m.duration.0 as f64 / it.speed).round() as i64);
            m.start = at(m.start);
            m
        })
        .collect()
}

/// The original of `piece`, a clip of a rendered file: whole if the piece is, else trimmed to what
/// the piece shows.
fn original_of(r: &RenderedClip, piece: &TrackItem) -> TrackItem {
    let mut it = r.original.clone();
    let (start, end) = (it.start, it.end());
    // a clip whose speed was changed since has no one place in the original: it starts where that does
    let plain = piece.speed == 1.0 && !piece.reverse && !piece.is_ramped() && piece.frame_hold.is_none();
    let from = if plain { r.origin + piece.source_in } else { start };
    let to = from + if plain { piece.duration } else { piece.duration.min(it.duration) };
    if (from, to) != (start, end) {
        // out before in, so the clip never gets shorter than nothing on the way
        if to > end {
            filmcraft_edit::move_edge(&mut it, Edge::Out, to - end, false);
        }
        filmcraft_edit::move_edge(&mut it, Edge::In, from - start, true);
        if to < end {
            filmcraft_edit::move_edge(&mut it, Edge::Out, to - end, false);
        }
    }
    it.id = piece.id;
    it.start = piece.start;
    (it.link, it.group, it.enabled) = (piece.link, piece.group, piece.enabled);
    it
}

fn restore(s: &mut Session, p: &Value) -> Result<Value> {
    let seq_id = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let mut back: Vec<(TrackItem, ItemId, bool)> = Vec::new();
    for c in clips_p(s, p) {
        let Some((tid, piece)) = q.find_item(c) else { continue };
        let Some(r) = s.project.rendered.get(&piece.item) else { continue };
        if back.iter().any(|b| b.0.id == c) {
            continue;
        }
        if q.track(tid).is_some_and(|t| t.locked) {
            return Err(other(format!("{} is on a locked track", piece.name)));
        }
        if s.project.item(r.original.item).is_none() {
            return Err(other(format!("the original of {} is no longer in the project", piece.name)));
        }
        let added = piece.effects.iter().any(|e| e.def().is_none_or(|d| !d.intrinsic));
        back.push((original_of(r, piece), piece.item, added));
    }
    if back.is_empty() {
        return Err(bad(RESTORE, "select a clip made with Render and Replace"));
    }
    s.edit("Restore Unrendered", |pr, st| {
        let q = pr.sequence_mut(seq_id).ok_or(EngineError::NoSequence)?;
        for (it, ..) in &back {
            if let Some((_, now)) = q.find_item_mut(it.id) {
                *now = it.clone();
            }
        }
        // the rendered item goes with its last clip; the file stays on disk, for undo
        for (_, file, _) in &back {
            let shown = pr.sequences().filter_map(|i| i.as_sequence()).flat_map(|q| q.all_tracks()).flat_map(|t| &t.items).any(|i| i.item == *file);
            let kept = pr.rendered.values().any(|r| r.original.item == *file);
            let parent = pr.items.values().any(|i| matches!(i.kind, ItemKind::Subclip { parent, .. } if parent == *file));
            if !shown && !kept && !parent {
                pr.items.remove(file);
                pr.root.remove_item(*file);
                pr.rendered.remove(file);
                st.project_selection.retain(|i| i != file);
            }
        }
        Ok(())
    })?;
    if back.iter().any(|b| b.2) {
        s.toast("Restore Unrendered: effects added after the render went with the rendered clip. Undo brings them back");
    }
    Ok(json!({"restored": back.iter().map(|b| b.0.id.0).collect::<Vec<_>>()}))
}
