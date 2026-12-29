//! Video plug-ins in a session: which are installed, and telling the user when one is missing or did
//! not make its picture.
//!
//! A plug-in is a video effect like any other: `effects.apply` adds one by id or name, `effects.setParam`
//! and the keyframe commands change its parameters. The commands here are for what only plug-ins have.
//! How they run on a picture is in `filmcraft_render::video_plugins`.

use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

use filmcraft_project::effect::plugin;
use filmcraft_project::{EffectDef, EffectInstance, Project, find_effect};
use filmcraft_render::video_plugins::{self, PluginError, Problem, VideoParamKind, VideoPluginInfo};
use serde_json::{Value, json};

use crate::audio_plugins::Used;
use crate::commands::{CommandSpec, NamedKeys, always, bad, str_p};
use crate::{EngineError, Result, Session};

/// What the user was already told about video plug-ins.
#[derive(Default)]
pub struct Notices {
    /// The document whose plug-ins were looked at.
    document: Option<u64>,
    /// The newest report that was looked at.
    serial: u64,
    /// Plug-in and what happened to it.
    told: HashSet<(String, String)>,
}

/// The filters installed on this computer, as far as they were found.
pub fn installed() -> Vec<VideoPluginInfo> {
    video_plugins::host().map(|h| h.list()).unwrap_or_default()
}

fn searching() -> bool {
    video_plugins::host().is_some_and(|h| h.searching())
}

/// The plug-ins once all are found, for a command that is asked once.
fn all_installed() -> Vec<VideoPluginInfo> {
    let until = web_time::Instant::now() + Duration::from_secs(60);
    let mut now = installed();
    while searching() && web_time::Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
        now = installed();
    }
    now
}

/// The definition of an installed plug-in by its display name.
pub(crate) fn by_name(name: &str) -> Option<&'static EffectDef> {
    let name = name.trim();
    let find = |list: Vec<VideoPluginInfo>| list.into_iter().find(|i| i.name.eq_ignore_ascii_case(name));
    find(installed()).or_else(|| find(all_installed())).and_then(|i| find_effect(&i.id))
}

/// Why `effect` cannot be added, when it names a plug-in.
pub(crate) fn refusal(effect: &str) -> Option<EngineError> {
    let info = installed().into_iter().find(|i| i.id == effect || i.name.eq_ignore_ascii_case(effect.trim()));
    let (id, name) = match &info {
        Some(i) => (i.id.as_str(), i.name.as_str()),
        None if plugin::is_video(effect) => (effect, effect),
        None => return None,
    };
    let error = video_plugins::unopened(id).unwrap_or(PluginError::Missing);
    Some(EngineError::Other(format!("{name} {error}")))
}

/// The video plug-ins used anywhere in `project`, by id.
pub fn used(project: &Project) -> Vec<Used> {
    let mut found: BTreeMap<&str, Used> = BTreeMap::new();
    let sequences = project.items.keys().filter_map(|id| project.sequence(*id));
    let effects = sequences.flat_map(|q| q.video_tracks.iter().flat_map(|t| t.items.iter().flat_map(|i| &i.effects)));
    for e in effects.filter(|e| plugin::is_video(&e.effect)) {
        let u = found.entry(&e.effect).or_insert_with(|| {
            let (name, maker) = e.plugin.as_ref().map(|p| (p.name.clone(), p.maker.clone())).unwrap_or_default();
            Used { id: e.effect.clone(), name: if name.is_empty() { e.effect.clone() } else { name }, maker, count: 0 }
        });
        u.count += 1;
    }
    found.into_values().collect()
}

/// The plug-ins `project` uses that are not installed here.
pub fn missing(project: &Project) -> Vec<Used> {
    let used = used(project);
    if used.is_empty() {
        return used;
    }
    let have: HashSet<String> = installed().into_iter().map(|i| i.id).collect();
    used.into_iter().filter(|u| !have.contains(&u.id)).collect()
}

/// Why this effect does not change the picture, or did not, if it is a plug-in with a problem. Never
/// opens it, so a panel can ask while it draws.
pub fn trouble(e: &EffectInstance) -> Option<Problem> {
    if !plugin::is_video(&e.effect) {
        return None;
    }
    if let Some(p) = video_plugins::problems().into_iter().find(|p| p.id == e.effect && p.count > 0) {
        return Some(p);
    }
    let name = e.plugin.as_ref().map_or(e.effect.as_str(), |p| p.name.as_str());
    let problem = |error| Problem { id: e.effect.clone(), name: name.to_owned(), error, count: 1, pictures: 0, serial: 0 };
    if !installed().iter().any(|i| i.id == e.effect) {
        return (!searching()).then(|| problem(PluginError::Missing));
    }
    video_plugins::unopened(&e.effect).map(problem)
}

/// Tell the user about plug-ins that are missing from an opened project, and about ones that failed
/// since the last call. Each only once, until it gets a new chance.
pub(crate) fn poll(s: &mut Session) {
    if s.video_plugin_notices.document != Some(s.document_epoch) {
        let gone = missing(&s.project);
        // nothing is missing before everything was looked at
        if gone.is_empty() || !searching() {
            s.video_plugin_notices.document = Some(s.document_epoch);
            s.video_plugin_notices.told.retain(|(_, what)| *what != PluginError::Missing.to_string());
            tell_missing(s, gone);
        }
    }
    if video_plugins::last_serial() == s.video_plugin_notices.serial {
        return;
    }
    let since = std::mem::replace(&mut s.video_plugin_notices.serial, video_plugins::last_serial());
    for p in video_plugins::problems().into_iter().filter(|p| p.serial > since && p.count > 0) {
        let what = if p.bypassed() { p.message() } else { p.error.to_string() };
        if s.video_plugin_notices.told.insert((p.id.clone(), what)) {
            s.error_toast("video plug-ins", p.message());
        }
    }
}

fn tell_missing(s: &mut Session, gone: Vec<Used>) {
    if gone.is_empty() {
        return;
    }
    let names: Vec<&str> = gone.iter().map(|u| u.name.as_str()).collect();
    let message = format!(
        "This project uses video plug-ins that are not installed on this computer: {}. The picture passes through them unchanged, and their settings are kept.",
        names.join(", ")
    );
    s.error_toast("video plug-ins", message);
    s.video_plugin_notices.told.extend(gone.into_iter().map(|u| (u.id, PluginError::Missing.to_string())));
}

// ------------------------------------------------------------------------------------- commands

fn system() -> Result<std::sync::Arc<dyn video_plugins::VideoPluginHost>> {
    video_plugins::host().ok_or_else(|| EngineError::Other("video plug-ins are not available in this version".into()))
}

fn info_json(i: &VideoPluginInfo) -> Value {
    json!({"id": i.id, "name": i.name, "version": i.version, "group": i.group})
}

/// The entries `effects.list` adds. Their parameters are listed once they were opened: asking for a
/// list must not open every plug-in on the computer.
pub(crate) fn effect_list_json() -> Vec<Value> {
    installed()
        .iter()
        .map(|i| {
            let def = plugin::is_known(&i.id).then(|| find_effect(&i.id)).flatten();
            let folder = video_plugins::category(&i.group);
            let mut v = info_json(i);
            v["kind"] = json!("Video");
            v["category"] = json!(folder);
            v["folder"] = json!(folder[1]);
            v["path"] = json!(folder.join("/"));
            v["params"] = def.map_or(Value::Null, |d| json!(d.params.iter().map(|p| p.id).collect::<Vec<_>>()));
            v["badges"] = json!({"accelerated": false, "float32": false, "yuv": false});
            v
        })
        .collect()
}

fn unreadable_json() -> Value {
    let list = video_plugins::host().map(|h| h.unreadable()).unwrap_or_default();
    list.iter().map(|(file, why)| json!({"file": file, "problem": why})).collect()
}

fn list(_: &mut Session, p: &Value) -> Result<Value> {
    system()?;
    let query = str_p(p, "query").unwrap_or_default().trim().to_lowercase();
    let hit = |i: &VideoPluginInfo| query.is_empty() || i.name.to_lowercase().contains(&query) || i.group.to_lowercase().contains(&query);
    Ok(Value::Array(all_installed().iter().filter(|i| hit(i)).map(info_json).collect()))
}

fn rescan(s: &mut Session, _: &Value) -> Result<Value> {
    system()?;
    let before: HashSet<String> = installed().into_iter().map(|i| i.id).collect();
    let now = video_plugins::rescan();
    s.video_plugin_notices.told.clear();
    let new: Vec<_> = now.iter().filter(|i| !before.contains(&i.id)).collect();
    let still = if searching() { ". Still looking" } else { "" };
    s.toast(match new.len() {
        0 => format!("{} video plug-ins found, none of them new{still}", now.len()),
        n => format!("{} video plug-ins found, {n} of them new{still}", now.len()),
    });
    // pictures that were made without a plug-in are made again
    s.bump_view();
    Ok(json!({"count": now.len(), "added": new.into_iter().map(info_json).collect::<Vec<_>>(), "searching": searching(), "unreadable": unreadable_json()}))
}

fn describe(_: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "videoPlugins.describe";
    let host = system()?;
    let wanted = str_p(p, "effect").ok_or_else(|| bad(CMD, "need `effect` (the id or name of a plug-in)"))?;
    let info = all_installed().into_iter().find(|i| i.id == wanted || i.name.eq_ignore_ascii_case(wanted));
    let info = info.ok_or_else(|| EngineError::Other(format!("{wanted} {}", PluginError::Missing)))?;
    let d = host.describe(&info.id).map_err(|e| EngineError::Other(format!("{} {e}", info.name)))?;
    let mut v = info_json(&d.info);
    let params = d.params.iter().map(|p| {
        let mut j = json!({"id": p.id, "label": p.label, "group": p.group, "default": serde_json::to_value(&p.default).unwrap_or_default(), "animatable": p.animatable});
        match &p.kind {
            VideoParamKind::Number { min, max, unit, .. } => (j["type"], j["min"], j["max"], j["unit"]) = (json!("float"), json!(min), json!(max), json!(unit)),
            VideoParamKind::Switch => j["type"] = json!("bool"),
            VideoParamKind::Choice(names) => (j["type"], j["options"]) = (json!("choice"), json!(names)),
            VideoParamKind::Color => j["type"] = json!("color"),
            VideoParamKind::Point => j["type"] = json!("point"),
            VideoParamKind::Angle => j["type"] = json!("angle"),
            VideoParamKind::Text => j["type"] = json!("text"),
        }
        j
    });
    v["params"] = params.collect();
    v["leftOut"] = json!(d.left_out);
    v["otherFrames"] = json!(d.temporal);
    Ok(v)
}

fn status(s: &mut Session, _: &Value) -> Result<Value> {
    let installed = all_installed().len();
    let used_json = |u: &Used| json!({"id": u.id, "name": u.name, "group": u.maker, "uses": u.count});
    let problem = |p: &Problem| json!({"id": p.id, "name": p.name, "message": p.message(), "bypassed": p.bypassed(), "count": p.count, "pictures": p.pictures});
    Ok(json!({
        "available": video_plugins::host().is_some(),
        "installed": installed,
        "searching": searching(),
        "unreadable": unreadable_json(),
        "used": used(&s.project).iter().map(used_json).collect::<Vec<_>>(),
        "missing": missing(&s.project).iter().map(used_json).collect::<Vec<_>>(),
        "problems": video_plugins::problems().iter().map(problem).collect::<Vec<_>>(),
    }))
}

fn retry(s: &mut Session, p: &Value) -> Result<Value> {
    let only = str_p(p, "effect");
    let picked: Vec<String> = video_plugins::problems().into_iter().map(|p| p.id).filter(|id| only.is_none_or(|o| o == id)).collect();
    for id in &picked {
        video_plugins::retry(id);
        plugin::forget(|x| x == id);
    }
    s.video_plugin_notices.told.retain(|(id, _)| !picked.contains(id));
    // the monitor shows the picture that was made without it
    s.bump_view();
    Ok(json!({"retried": picked}))
}

pub(crate) fn commands() -> Vec<CommandSpec> {
    let query =
        |id, label, params, run| CommandSpec { id, label, menu: &[], shortcut: None, params, enabled: always, run, journal: false, named: NamedKeys::NONE };
    vec![
        query("videoPlugins.list", "List Video Plug-ins", r#"{"query":str?} (OpenFX filters; add one with effects.apply)"#, list),
        query("videoPlugins.rescan", "Look for Video Plug-ins Again", "{}", rescan),
        query("videoPlugins.describe", "Describe a Video Plug-in", r#"{"effect":id|name} (opens it: parameters, and controls that are left out)"#, describe),
        query("videoPlugins.status", "Video Plug-in Status", "{} (the plug-ins the project uses, and which are missing, bypassed or unreadable)", status),
        query("videoPlugins.retry", "Try Failed Video Plug-ins Again", r#"{"effect":id?}"#, retry),
    ]
}
