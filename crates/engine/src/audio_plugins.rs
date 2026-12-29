//! Audio plug-ins in a session: which are installed, their saved settings, and telling the user
//! when one is missing or had to be bypassed.
//!
//! A plug-in is an audio effect like any other: `effects.apply` and `mixer.addInsert` add one by id
//! or name, `effects.setParam` and the keyframe commands change its parameters. The commands here
//! are for what only plug-ins have. How they run in a mix is in
//! `filmcraft_render::audio_fx::plugins`; the desktop programs hand over the plug-in system of the
//! computer when they start, as they do with video decoders. The mixer is a function of a project
//! and not of a session, so it cannot be a field of [`Session`] like the screen recorder.

use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

use filmcraft_project::effect::plugin::{self, PluginState};
use filmcraft_project::{ClipId, EffectDef, EffectInstance, Param, ParamValue, Project, TrackId, find_effect};
use filmcraft_render::audio_fx::plugins::{self, PluginDescription, PluginError, PluginInfo, PluginParamKind, Problem};
use serde_json::{Value, json};

use crate::commands::{CommandSpec, NamedKeys, always, bad, clip_p, has_seq, str_p, u64_p};
use crate::{EngineError, Result, Session};

/// What the user was already told about plug-ins.
#[derive(Default)]
pub struct Notices {
    /// The document whose plug-ins were looked at.
    document: Option<u64>,
    /// The newest report that was looked at.
    serial: u64,
    /// Plug-in and what happened to it.
    told: HashSet<(String, String)>,
}

/// The effect plug-ins installed on this computer.
pub fn installed() -> Vec<PluginInfo> {
    plugins::host().map(|h| h.list()).unwrap_or_default()
}

/// Whether the plug-in systems are still looking, so [`installed`] may be short of some.
fn searching() -> bool {
    plugins::host().is_some_and(|h| h.searching())
}

/// The plug-ins once all are found: a command is asked once and has to give the whole answer. Only
/// the first start after plug-ins were installed has anything to wait for.
fn all_installed() -> Vec<PluginInfo> {
    let now = installed();
    if !searching() {
        return now;
    }
    plugins::settle(Duration::from_secs(60));
    installed()
}

/// The definition of an installed plug-in by its display name.
pub(crate) fn by_name(name: &str) -> Option<&'static EffectDef> {
    let name = name.trim();
    let find = |list: Vec<PluginInfo>| list.into_iter().find(|i| i.name.eq_ignore_ascii_case(name));
    find(installed()).or_else(|| find(all_installed())).and_then(|i| find_effect(&i.id))
}

/// Why `effect` cannot be added, when it names a plug-in.
pub(crate) fn refusal(effect: &str) -> Option<EngineError> {
    let info = installed().into_iter().find(|i| i.id == effect || i.name.eq_ignore_ascii_case(effect.trim()));
    let (id, name) = match &info {
        Some(i) => (i.id.as_str(), i.name.as_str()),
        None if plugin::is_plugin(effect) => (effect, effect),
        None => return None,
    };
    let error = plugins::unopened(id).unwrap_or(PluginError::Missing);
    Some(EngineError::Other(format!("{name} {error}")))
}

/// A plug-in that a project uses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Used {
    pub id: String,
    pub name: String,
    pub maker: String,
    pub count: usize,
}

/// The plug-ins used anywhere in `project`, by id.
pub fn used(project: &Project) -> Vec<Used> {
    let mut found: BTreeMap<&str, Used> = BTreeMap::new();
    let sequences = project.items.keys().filter_map(|id| project.sequence(*id));
    let effects = sequences.flat_map(|q| {
        let tracks = q.audio_tracks.iter().chain(&q.submix_tracks);
        tracks.flat_map(|t| t.effects.iter().chain(t.items.iter().flat_map(|i| &i.effects))).chain(&q.master_effects)
    });
    for e in effects.filter(|e| plugin::is_plugin(&e.effect)) {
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

/// The presets the plug-in `effect` comes with, once it was opened.
pub fn presets(effect: &str) -> std::sync::Arc<[String]> {
    plugins::presets(effect)
}

/// Why this effect is not heard, or was not, if it is a plug-in with a problem. Never opens it, so a
/// panel can ask while it draws.
pub fn trouble(e: &EffectInstance) -> Option<Problem> {
    if !plugin::is_plugin(&e.effect) {
        return None;
    }
    if let Some(p) = plugins::problems().into_iter().find(|p| p.id == e.effect) {
        return Some(p);
    }
    let name = e.plugin.as_ref().map_or(e.effect.as_str(), |p| p.name.as_str());
    if !installed().iter().any(|i| i.id == e.effect) {
        // nothing is missing before everything was looked at
        return (!searching()).then(|| problem(&e.effect, name, PluginError::Missing));
    }
    plugins::unopened(&e.effect).map(|error| problem(&e.effect, name, error))
}

fn problem(id: &str, name: &str, error: PluginError) -> Problem {
    Problem { id: id.to_owned(), name: name.to_owned(), error, count: 1, serial: 0, offline: false }
}

/// Tell the user about plug-ins that are missing from an opened project, and about ones that had to
/// be bypassed since the last call. Each only once, until it gets a new chance.
pub(crate) fn poll(s: &mut Session) {
    if s.plugin_notices.document != Some(s.document_epoch) {
        let used = used(&s.project);
        // Nothing is missing before everything was looked at; the first look at the list starts that.
        let wait = !missing(&s.project).is_empty() && searching();
        if !wait {
            s.plugin_notices.document = Some(s.document_epoch);
            s.plugin_notices.told.retain(|(_, what)| *what != PluginError::Missing.to_string());
        }
        if !used.is_empty() && !wait {
            tell_missing(s);
            open_ahead(used);
        }
    }
    if plugins::last_serial() == s.plugin_notices.serial {
        return;
    }
    let since = std::mem::replace(&mut s.plugin_notices.serial, plugins::last_serial());
    for p in plugins::problems().into_iter().filter(|p| p.serial > since) {
        // a crash that was survived and one that ended in a bypass are two things to say
        let what = if p.bypassed() { p.message() } else { p.error.to_string() };
        if s.plugin_notices.told.insert((p.id.clone(), what)) {
            s.error_toast("audio plug-ins", p.message());
        }
    }
}

fn tell_missing(s: &mut Session) {
    let gone = missing(&s.project);
    if gone.is_empty() {
        return;
    }
    let names: Vec<String> = gone.iter().map(|u| if u.maker.is_empty() { u.name.clone() } else { format!("{} ({})", u.name, u.maker) }).collect();
    let message = format!(
        "This project uses audio plug-ins that are not installed on this computer: {}. The sound passes through them unchanged, and their settings are kept.",
        names.join(", ")
    );
    s.error_toast("audio plug-ins", message);
    s.plugin_notices.told.extend(gone.into_iter().map(|u| (u.id, PluginError::Missing.to_string())));
}

/// Open the plug-ins of a project before they are needed, so the first play does not wait for them.
fn open_ahead(used: Vec<Used>) {
    #[cfg(not(target_arch = "wasm32"))]
    if used.iter().any(|u| !plugin::is_known(&u.id)) {
        let opened = std::thread::Builder::new().name("audio-plug-ins".into()).spawn(move || {
            for u in used {
                find_effect(&u.id);
            }
        });
        if let Err(e) = opened {
            log::debug!("plug-ins are opened when they are needed: {e}");
        }
    }
    #[cfg(target_arch = "wasm32")]
    drop(used);
}

// ------------------------------------------------------------------------------------- commands

/// Where an effect sits.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Place {
    Clip(ClipId, usize),
    Strip(TrackId, usize),
}

fn place_p(s: &Session, p: &Value, cmd: &str) -> Result<Place> {
    if let Some(strip) = p.get("strip") {
        let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
        let id = crate::mixer::strip_ref(seq, strip).ok_or_else(|| bad(cmd, "no such strip"))?;
        let slot = u64_p(p, "slot").ok_or_else(|| bad(cmd, "need `slot` (0-based)"))?;
        return Ok(Place::Strip(id, slot as usize));
    }
    let clip = clip_p(p, "clip").ok_or_else(|| bad(cmd, "need `clip` and `index`, or `strip` and `slot`"))?;
    let index = u64_p(p, "index").ok_or_else(|| bad(cmd, "need `index`"))?;
    Ok(Place::Clip(clip, index as usize))
}

fn effect_at(s: &Session, at: Place, cmd: &str) -> Result<EffectInstance> {
    let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let e = match at {
        Place::Clip(c, i) => seq.find_item(c).and_then(|(_, it)| it.effects.get(i)).cloned(),
        Place::Strip(t, i) => seq.strip(t).and_then(|t| t.effects.get(i).cloned()),
    };
    let e = e.ok_or_else(|| bad(cmd, "no effect there"))?;
    if plugin::is_plugin(&e.effect) { Ok(e) } else { Err(bad(cmd, format!("`{}` is not an audio plug-in", e.effect))) }
}

fn failed(name: &str, e: PluginError) -> EngineError {
    EngineError::Other(format!("{name} {e}"))
}

fn name_of(e: &EffectInstance) -> String {
    e.plugin.as_ref().map(|p| p.name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| e.effect.clone())
}

fn system() -> Result<std::sync::Arc<dyn plugins::PluginHost>> {
    plugins::host().ok_or_else(|| EngineError::Other("audio plug-ins are not available in this version".into()))
}

/// Give the effect at `at` the settings in `d`. Parameters with keyframes keep them; their names are
/// returned, because the keyframes go on deciding what is heard.
fn adopt(s: &mut Session, at: Place, d: &PluginDescription, label: &str, cmd: &str) -> Result<Vec<String>> {
    let state = PluginState::new(&d.state).ok_or_else(|| {
        EngineError::Other(format!(
            "the settings of {} take {} MB, more than the {} MB a project keeps",
            d.info.name,
            d.state.len() >> 20,
            plugin::MAX_STATE_BYTES >> 20
        ))
    })?;
    let change = |e: &mut EffectInstance| {
        let mut animated = Vec::new();
        for p in &d.params {
            let value = match p.kind {
                PluginParamKind::Number { .. } => ParamValue::Float(p.value),
                PluginParamKind::Switch => ParamValue::Bool(p.value >= 0.5),
                PluginParamKind::Choice(_) => ParamValue::Choice(p.value as u32),
            };
            let slot = e.params.entry(p.id.clone()).or_insert_with(|| Param::new(value.clone()));
            slot.value = value;
            if slot.is_animated() {
                animated.push(p.label.clone());
            }
        }
        let record = e.plugin.get_or_insert_default();
        (record.name, record.maker, record.version, record.state) = (d.info.name.clone(), d.info.maker.clone(), d.info.version.clone(), state);
        animated
    };
    s.edit_sequence(label, |q, _, _| {
        let e = match at {
            Place::Clip(c, i) => {
                let (_, it) = q.find_item_mut(c).ok_or(filmcraft_edit::EditError::NoItem(c))?;
                return it.effects.get_mut(i).map(change).ok_or_else(|| bad(cmd, "no effect there"));
            }
            Place::Strip(t, i) => q.with_strip_mut(t, |t| t.effects.get_mut(i).map(change)),
        };
        e.flatten().ok_or_else(|| bad(cmd, "no effect there"))
    })
}

fn info_json(i: &PluginInfo) -> Value {
    json!({"id": i.id, "name": i.name, "maker": i.maker, "version": i.version})
}

/// The entries `effects.list` adds for plug-ins. Their parameters are listed once they were opened:
/// asking for a list must not open every plug-in on the computer.
pub(crate) fn effect_list_json() -> Vec<Value> {
    installed()
        .iter()
        .map(|i| {
            let def = plugin::is_known(&i.id).then(|| find_effect(&i.id)).flatten();
            let mut v = info_json(i);
            v["kind"] = json!("Audio");
            let folder = plugin::folder(&i.id);
            v["category"] = json!(folder);
            v["folder"] = json!(folder[1]);
            v["path"] = json!(folder.join("/"));
            v["params"] = def.map_or(Value::Null, |d| json!(d.params.iter().map(|p| p.id).collect::<Vec<_>>()));
            v["badges"] = json!({"accelerated": false, "float32": false, "yuv": false});
            v
        })
        .collect()
}

/// The plug-ins that match a query, of one system or of all.
fn list_of(p: &Value, folder: Option<&[&str]>) -> Result<Value> {
    system()?;
    let query = str_p(p, "query").unwrap_or_default().trim().to_lowercase();
    let hit = |i: &PluginInfo| {
        folder.is_none_or(|f| plugin::folder(&i.id) == f)
            && (query.is_empty() || i.name.to_lowercase().contains(&query) || i.maker.to_lowercase().contains(&query))
    };
    Ok(Value::Array(all_installed().iter().filter(|i| hit(i)).map(info_json).collect()))
}

fn list(_: &mut Session, p: &Value) -> Result<Value> {
    list_of(p, None)
}

fn list_units(_: &mut Session, p: &Value) -> Result<Value> {
    list_of(p, Some(plugin::AUDIO_UNITS))
}

/// The plug-in files that could not be read, for people and for commands.
fn unreadable() -> Vec<(String, String)> {
    plugins::host().map(|h| h.unreadable()).unwrap_or_default()
}

fn unreadable_json() -> Value {
    unreadable().iter().map(|(file, why)| json!({"file": file, "problem": why})).collect()
}

fn rescan(s: &mut Session, _: &Value) -> Result<Value> {
    system()?;
    let before: HashSet<String> = installed().into_iter().map(|i| i.id).collect();
    let now = plugins::rescan();
    s.plugin_notices.told.clear();
    let ids: HashSet<&str> = now.iter().map(|i| i.id.as_str()).collect();
    let new = now.iter().filter(|i| !before.contains(&i.id)).count();
    let still = if searching() { ". Still looking" } else { "" };
    s.toast(if new == 0 {
        format!("{} audio plug-ins found, none of them new{still}", now.len())
    } else {
        format!("{} audio plug-ins found, {new} of them new{still}", now.len())
    });
    let bad = unreadable();
    if let [(file, why), rest @ ..] = bad.as_slice() {
        let name = std::path::Path::new(file).file_name().map_or(file.clone(), |n| n.to_string_lossy().into_owned());
        let more = if rest.is_empty() { String::new() } else { format!(" {} more plug-in files could not be used either.", rest.len()) };
        s.error_toast("audio plug-ins", format!("{name} {why}.{more}"));
    }
    Ok(json!({
        "count": now.len(),
        "added": now.iter().filter(|i| !before.contains(&i.id)).map(info_json).collect::<Vec<_>>(),
        "removed": before.iter().filter(|id| !ids.contains(id.as_str())).collect::<Vec<_>>(),
        "searching": searching(),
        "unreadable": unreadable_json(),
    }))
}

fn describe(_: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "audioUnits.describe";
    let host = system()?;
    let wanted = str_p(p, "effect").ok_or_else(|| bad(CMD, "need `effect` (the id or name of a plug-in)"))?;
    let find = |list: Vec<PluginInfo>| list.into_iter().find(|i| i.id == wanted || i.name.eq_ignore_ascii_case(wanted));
    let info = find(installed()).or_else(|| find(all_installed()));
    let info = info.ok_or_else(|| EngineError::Other(format!("{wanted} {}", PluginError::Missing)))?;
    let d = host.describe(&info.id, None).map_err(|e| failed(&info.name, e))?;
    let mut v = info_json(&d.info);
    let params = d.params.iter().map(|p| {
        let mut j = json!({"id": p.id, "label": p.label, "group": p.group, "value": p.value, "animatable": p.animatable});
        match &p.kind {
            PluginParamKind::Number { min, max, unit, .. } => {
                (j["type"], j["min"], j["max"], j["unit"]) = (json!("float"), json!(min), json!(max), json!(unit))
            }
            PluginParamKind::Switch => j["type"] = json!("bool"),
            PluginParamKind::Choice(names) => (j["type"], j["options"]) = (json!("choice"), json!(names)),
        }
        j
    });
    v["params"] = params.collect();
    v["hiddenParams"] = json!(d.hidden_params);
    v["presets"] = json!(d.presets);
    v["latencySeconds"] = json!(d.latency_seconds);
    v["tailSeconds"] = json!(d.tail_seconds);
    v["separateProcess"] = json!(d.separate_process);
    v["stateBytes"] = json!(d.state.len());
    Ok(v)
}

fn get_state(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "audioUnits.getState";
    let e = effect_at(s, place_p(s, p, CMD)?, CMD)?;
    let record = e.plugin.as_deref().cloned().unwrap_or_default();
    let mut v = json!({"effect": e.effect, "name": record.name, "maker": record.maker, "version": record.version});
    // the plug-in puts the parameters into its settings; without it there are only the ones the project keeps
    let values: Vec<(String, f32)> = e.params.iter().filter_map(|(id, p)| Some((id.clone(), p.value.as_f64()? as f32))).collect();
    let state = match system().map(|h| h.save_state(&e.effect, &record.state, &values)) {
        Ok(Ok(bytes)) => {
            v["includesParameters"] = json!(true);
            PluginState::new(&bytes).ok_or_else(|| EngineError::Other(format!("the settings of {} are too large", record.name)))?
        }
        Ok(Err(PluginError::Missing)) | Err(_) => {
            v["includesParameters"] = json!(false);
            record.state
        }
        Ok(Err(error)) => return Err(failed(&name_of(&e), error)),
    };
    v["bytes"] = json!(state.bytes().len());
    v["state"] = json!(state.to_base64());
    Ok(v)
}

fn set_state(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "audioUnits.setState";
    let at = place_p(s, p, CMD)?;
    let e = effect_at(s, at, CMD)?;
    let text = str_p(p, "state").ok_or_else(|| bad(CMD, "need `state` (base64, as audioUnits.getState returns it)"))?;
    let state = PluginState::from_base64(text).filter(|s| !s.is_empty());
    let state = state.ok_or_else(|| bad(CMD, format!("`state` must be base64 of at most {} MB", plugin::MAX_STATE_BYTES >> 20)))?;
    // the plug-in itself decides whether these are its settings
    let d = system()?.describe(&e.effect, Some(&state)).map_err(|error| failed(&name_of(&e), error))?;
    let animated = adopt(s, at, &d, "Plug-in Settings", CMD)?;
    Ok(json!({"bytes": d.state.len(), "animated": animated}))
}

fn apply_preset(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "audioUnits.applyPreset";
    let at = place_p(s, p, CMD)?;
    let e = effect_at(s, at, CMD)?;
    let (host, name) = (system()?, name_of(&e));
    let presets = host.describe(&e.effect, None).map_err(|error| failed(&name, error))?.presets;
    let pick = match p.get("preset") {
        Some(Value::String(n)) => presets.iter().position(|x| x.eq_ignore_ascii_case(n.trim())),
        Some(v) => v.as_u64().map(|i| i as usize).filter(|i| *i < presets.len()),
        None => None,
    };
    let pick =
        pick.ok_or_else(|| bad(CMD, if presets.is_empty() { format!("{name} has no presets") } else { format!("`preset` must be one of {presets:?}") }))?;
    let d = host.describe_preset(&e.effect, pick).map_err(|error| failed(&name, error))?;
    let animated = adopt(s, at, &d, "Plug-in Preset", CMD)?;
    Ok(json!({"preset": presets[pick], "animated": animated}))
}

fn problem_json(p: &Problem) -> Value {
    json!({"id": p.id, "name": p.name, "message": p.message(), "bypassed": p.bypassed(), "count": p.count, "duringExport": p.offline})
}

fn status(s: &mut Session, _: &Value) -> Result<Value> {
    let installed = all_installed().len();
    let used_json = |u: &Used| json!({"id": u.id, "name": u.name, "maker": u.maker, "uses": u.count});
    Ok(json!({
        "available": plugins::host().is_some(),
        "installed": installed,
        "searching": searching(),
        "unreadable": unreadable_json(),
        "used": used(&s.project).iter().map(used_json).collect::<Vec<_>>(),
        "missing": missing(&s.project).iter().map(used_json).collect::<Vec<_>>(),
        "problems": plugins::problems().iter().map(problem_json).collect::<Vec<_>>(),
    }))
}

fn retry(s: &mut Session, p: &Value) -> Result<Value> {
    let only = str_p(p, "effect");
    let picked: Vec<String> = plugins::problems().into_iter().map(|p| p.id).filter(|id| only.is_none_or(|o| o == id)).collect();
    for id in &picked {
        plugins::retry(id);
        plugin::forget(|x| x == id);
    }
    s.plugin_notices.told.retain(|(id, _)| !picked.contains(id));
    // panels that show the message are drawn again
    s.bump_view();
    Ok(json!({"retried": picked}))
}

pub(crate) fn commands() -> Vec<CommandSpec> {
    const PLACE: &str = r#"{"clip":id,"index":n}|{"strip":id|name,"slot":n}"#;
    let query =
        |id, label, params, run| CommandSpec { id, label, menu: &[], shortcut: None, params, enabled: always, run, journal: false, named: NamedKeys::NONE };
    let change =
        |id, label, params, run| CommandSpec { id, label, menu: &[], shortcut: None, params, enabled: has_seq, run, journal: true, named: NamedKeys::NONE };
    vec![
        query("audioPlugins.list", "List Audio Plug-ins", r#"{"query":str?} (Audio Units and VST3; add one with effects.apply or mixer.addInsert)"#, list),
        query("audioPlugins.rescan", "Look for Audio Plug-ins Again", "{}", rescan),
        query(
            "audioPlugins.describe",
            "Describe an Audio Plug-in",
            r#"{"effect":"vst3:<class>"|"au:aufx:lpas:appl"|name} (opens it: parameters, presets, latency)"#,
            describe,
        ),
        query("audioPlugins.status", "Audio Plug-in Status", "{} (the plug-ins the project uses, and which are missing, bypassed or unreadable)", status),
        query("audioPlugins.retry", "Try Bypassed Audio Plug-ins Again", r#"{"effect":id?}"#, retry),
        query("audioPlugins.getState", "Get Audio Plug-in Settings", PLACE, get_state),
        change(
            "audioPlugins.setState",
            "Set Audio Plug-in Settings",
            r#"{"clip":id,"index":n,"state":base64}|{"strip":id|name,"slot":n,"state":base64}"#,
            set_state,
        ),
        change(
            "audioPlugins.applyPreset",
            "Apply Audio Plug-in Preset",
            r#"{"clip":id,"index":n,"preset":name|n}|{"strip":id|name,"slot":n,"preset":name|n}"#,
            apply_preset,
        ),
        // the names from when Audio Units were the only plug-ins; all but the list do the same
        query("audioUnits.list", "List Audio Units", r#"{"query":str?} (add one with effects.apply or mixer.addInsert)"#, list_units),
        query("audioUnits.rescan", "Look for Audio Units Again", "{}", rescan),
        query(
            "audioUnits.describe",
            "Describe an Audio Unit",
            r#"{"effect":"au:aufx:lpas:appl"|"AULowpass"} (opens it: parameters, presets, latency)"#,
            describe,
        ),
        query("audioUnits.status", "Audio Unit Status", "{} (the plug-ins the project uses, and which are missing or bypassed)", status),
        query("audioUnits.retry", "Try Bypassed Audio Units Again", r#"{"effect":id?}"#, retry),
        query("audioUnits.getState", "Get Audio Unit Settings", PLACE, get_state),
        change(
            "audioUnits.setState",
            "Set Audio Unit Settings",
            r#"{"clip":id,"index":n,"state":base64}|{"strip":id|name,"slot":n,"state":base64}"#,
            set_state,
        ),
        change(
            "audioUnits.applyPreset",
            "Apply Audio Unit Preset",
            r#"{"clip":id,"index":n,"preset":name|n}|{"strip":id|name,"slot":n,"preset":name|n}"#,
            apply_preset,
        ),
    ]
}

#[cfg(test)]
#[path = "audio_plugins_tests.rs"]
mod tests;
