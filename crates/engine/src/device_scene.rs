//! 3D device scenes: put clips on a device, change it, and write camera moves (`device.*`).
//!
//! A scene is one `device_scene` effect ([`filmcraft_project::effect::device`]), drawn by
//! `filmcraft_render::device3d`, so everything here only writes that effect's parameters and
//! keyframes. A preset leaves ordinary keyframes in Effect Controls; nothing links back to it.
//! Every command is one Undo step.

use filmcraft_project::effect::device::{
    BACKGROUNDS, CAMERA_PARAMS, DEVICE_SCENE, DEVICES, LIGHT_PARAMS, MODEL_FILE, MODEL_SCREEN, OWN_MODEL, PLACEMENT_PARAMS, SCREEN_FITS,
};
use filmcraft_project::{ClipId, EffectInstance, Interpolation, ItemKind, Keyframe, Param, ParamValue, TrackItem, TrackKind, find_effect};
use filmcraft_render::device3d::{self, Frame};
use filmcraft_time::Tick;
use serde_json::{Value, json};

use crate::commands::{CommandSpec, NamedKeys, always, bad, clips_p, f64_p, has_selection, has_seq, reset_params, str_p, time_p};
use crate::{EngineError, Result, Session};

/// An animation preset: what the Device Studio lists and `device.applyPreset` writes.
#[derive(Clone, Copy, Debug)]
pub struct Preset {
    pub name: &'static str,
    pub about: &'static str,
    /// How many clips it needs.
    pub clips: usize,
    /// The device it switches to, when it only makes sense on one.
    pub device: Option<u32>,
    write: fn(&mut Rig<'_>),
}

pub const PRESETS: &[Preset] = &[
    Preset { name: "Reveal", about: "The device swings in, lands and wakes its screen", clips: 1, device: None, write: reveal },
    Preset { name: "Floating", about: "Hovers and sways gently for the whole clip", clips: 1, device: None, write: floating },
    Preset { name: "Turntable", about: "Turns all the way round at a steady speed", clips: 1, device: None, write: turntable },
    Preset { name: "App Walkthrough", about: "The camera visits regions of the screen, then pulls back", clips: 1, device: None, write: walkthrough },
    Preset { name: "Side by Side", about: "Two clips on two devices, turned towards each other", clips: 2, device: None, write: beside },
    Preset { name: "Laptop Open", about: "The lid opens and the screen lights up", clips: 1, device: Some(LAPTOP), write: laptop_open },
];

const LAPTOP: u32 = 1;

/// Ready-made light set-ups: name, then values for the light parameters (colours as sRGB hex).
pub struct Lighting {
    pub name: &'static str,
    values: &'static [(&'static str, f64)],
    colors: &'static [(&'static str, u32)],
}

pub const LIGHTING: &[Lighting] = &[
    Lighting { name: "Studio", values: &[], colors: &[] },
    Lighting {
        name: "Soft",
        values: &[
            ("key_yaw", -20.0),
            ("key_pitch", 62.0),
            ("key_intensity", 80.0),
            ("key_size", 95.0),
            ("fill_intensity", 70.0),
            ("rim_intensity", 30.0),
            ("ambient", 130.0),
        ],
        colors: &[],
    },
    Lighting {
        name: "Dramatic",
        values: &[
            ("key_yaw", -72.0),
            ("key_pitch", 30.0),
            ("key_intensity", 150.0),
            ("key_size", 25.0),
            ("fill_intensity", 6.0),
            ("rim_intensity", 130.0),
            ("ambient", 35.0),
        ],
        colors: &[],
    },
    Lighting {
        name: "Warm",
        values: &[("key_yaw", 48.0), ("key_pitch", 34.0), ("key_intensity", 115.0), ("fill_intensity", 40.0), ("ambient", 85.0)],
        colors: &[("key_color", 0xffd9a8), ("fill_color", 0xc9dcff), ("rim_color", 0xffc488), ("ambient_color", 0xfff1e2)],
    },
    Lighting {
        name: "Two Tone",
        values: &[("key_yaw", -64.0), ("key_pitch", 26.0), ("key_intensity", 110.0), ("fill_intensity", 90.0), ("rim_intensity", 140.0), ("ambient", 40.0)],
        colors: &[("key_color", 0x7fb2ff), ("fill_color", 0xff8fc0), ("rim_color", 0xb79bff), ("ambient_color", 0xdfe4ff)],
    },
];

/// Ready-made body finishes: name, colour (sRGB hex), roughness, metalness.
pub const FINISHES: &[(&str, u32, f64, f64)] = &[
    ("Silver", 0xc9ccd1, 34.0, 90.0),
    ("Graphite", 0x4a4d53, 36.0, 90.0),
    ("Midnight", 0x232a3a, 34.0, 85.0),
    ("Champagne", 0xd8c3a5, 32.0, 90.0),
    ("Matte Black", 0x17181a, 70.0, 0.0),
    ("Porcelain", 0xf0f0ee, 22.0, 0.0),
];

macro_rules! device_cmd {
    ($id:literal, $label:literal, [$($m:literal),*], $params:expr, $enabled:expr, $run:expr) => {
        CommandSpec { id: $id, label: $label, menu: &[$($m),*], shortcut: None, params: $params, enabled: $enabled, run: $run, journal: true, named: NamedKeys::NONE }
    };
}

pub(crate) fn commands() -> Vec<CommandSpec> {
    vec![
        device_cmd!(
            "device.apply",
            "Put on 3D Device",
            ["Clip", "3D Device"],
            r#"{"clips":[id]?,"device":"Phone|Laptop|Desktop Monitor|Tablet"?,"fit":"Fit|Fill|Stretch"?,"background":"Transparent|Solid|Linear Gradient|Radial Gradient"? (default: a gradient for a clip with nothing under it)}"#,
            has_video_selection,
            apply
        ),
        device_cmd!("device.setDevice", "Change 3D Device", [], r#"{"clips":[id]?,"device":"Phone|Laptop|Desktop Monitor|Tablet"}"#, has_seq, set_device),
        device_cmd!(
            "device.setModel",
            "Use Your Own 3D Model",
            [],
            r#"{"clips":[id]?,"file":path (.glb or .gltf),"screen":material name|number from 1|null (nowhere)? (default: the one that looks like a screen)}"#,
            has_seq,
            set_model
        ),
        CommandSpec {
            id: "device.describeModel",
            label: "Describe a 3D Model",
            menu: &[],
            shortcut: None,
            params: r#"{"file":path} (its materials, and what of it is not shown)"#,
            enabled: always,
            run: describe_model,
            journal: false,
            named: NamedKeys::NONE,
        },
        device_cmd!(
            "device.applyPreset",
            "Apply 3D Device Preset",
            [],
            r#"{"clips":[id]?,"preset":"Reveal|Floating|Turntable|App Walkthrough|Side by Side|Laptop Open","device":str?,"regions":[[left,top,right,bottom]]? (App Walkthrough: fractions of the screen)}"#,
            has_seq,
            apply_preset
        ),
        device_cmd!("device.resetCamera", "Reset 3D Camera", ["Clip", "3D Device"], r#"{"clips":[id]?}"#, has_scene_selection, reset_camera),
        device_cmd!("device.resetScene", "Reset 3D Scene", ["Clip", "3D Device"], r#"{"clips":[id]?}"#, has_scene_selection, reset_scene),
        device_cmd!(
            "device.focus",
            "Move 3D Camera to Region",
            [],
            r#"{"clips":[id]?,"region":[left,top,right,bottom] (fractions of the screen),"time":ticks?,"duration":seconds?=1,"fill":0.05..1?=0.92}"#,
            has_seq,
            focus
        ),
        device_cmd!("device.keyCamera", "Add 3D Camera Keyframe", ["Clip", "3D Device"], r#"{"clips":[id]?,"time":ticks?}"#, has_scene_selection, key_camera),
        device_cmd!("device.setLighting", "Set 3D Lighting", [], r#"{"clips":[id]?,"lighting":"Studio|Soft|Dramatic|Warm|Two Tone"}"#, has_seq, set_lighting),
        device_cmd!(
            "device.setFinish",
            "Set 3D Device Finish",
            [],
            r#"{"clips":[id]?,"finish":"Silver|Graphite|Midnight|Champagne|Matte Black|Porcelain"}"#,
            has_seq,
            set_finish
        ),
        CommandSpec {
            id: "device.list",
            label: "List 3D Devices",
            menu: &[],
            shortcut: None,
            params: "{}",
            enabled: always,
            run: |_, _| Ok(list()),
            journal: false,
            named: NamedKeys::NONE,
        },
    ]
}

fn list() -> Value {
    json!({
        "devices": DEVICES,
        "presets": PRESETS.iter().map(|p| json!({"name": p.name, "about": p.about, "clips": p.clips, "device": p.device.and_then(|d| DEVICES.get(d as usize))})).collect::<Vec<_>>(),
        "lighting": LIGHTING.iter().map(|l| l.name).collect::<Vec<_>>(),
        "finishes": FINISHES.iter().map(|f| f.0).collect::<Vec<_>>(),
        "backgrounds": BACKGROUNDS,
    })
}

// ------------------------------------------------------------------ targets

/// The listed (or selected) clips that have a picture to put on a screen, in timeline order.
fn video_clips(s: &Session, p: &Value) -> Vec<ClipId> {
    let wanted = clips_p(s, p);
    let Some(q) = s.active_sequence() else { return Vec::new() };
    let mut found: Vec<(Tick, usize, ClipId)> = Vec::new();
    for (n, t) in q.tracks(TrackKind::Video).iter().enumerate() {
        for i in t.items.iter().filter(|i| wanted.contains(&i.id) && !matches!(s.project.item(i.item).map(|p| &p.kind), None | Some(ItemKind::Script(_)))) {
            found.push((i.start, n, i.id));
        }
    }
    found.sort();
    found.into_iter().map(|f| f.2).collect()
}

fn has_video_selection(s: &Session) -> std::result::Result<(), String> {
    has_selection(s)?;
    if video_clips(s, &Value::Null).is_empty() { Err("select a video clip, still or graphic".into()) } else { Ok(()) }
}

/// The first selected video clip that shows a 3D device, with its effect index.
pub fn selected_scene(s: &Session) -> Option<(ClipId, usize)> {
    let q = s.active_sequence()?;
    video_clips(s, &Value::Null).into_iter().find_map(|c| {
        let (_, i) = q.find_item(c)?;
        Some((c, i.effects.iter().position(|e| e.effect == DEVICE_SCENE)?))
    })
}

fn has_scene_selection(s: &Session) -> std::result::Result<(), String> {
    has_seq(s)?;
    selected_scene(s).map(|_| ()).ok_or_else(|| "select a clip with a 3D device".into())
}

/// What a scene command knows about a clip before it edits it.
struct Target {
    clip: ClipId,
    /// The clip's picture in its own pixels.
    size: (u32, u32),
    frame: Frame,
    /// Nothing visible lies under the clip.
    alone: bool,
}

fn targets(s: &Session, p: &Value, cmd: &str) -> Result<Vec<Target>> {
    let clips = video_clips(s, p);
    if clips.is_empty() {
        return Err(bad(cmd, "select a video clip, still or graphic first"));
    }
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    if let Some(name) = clips.iter().filter_map(|c| q.find_item(*c)).find_map(|(t, _)| q.track(t).filter(|t| t.locked).map(|t| t.name.clone())) {
        return Err(bad(cmd, format!("track {name} is locked")));
    }
    let full = (q.settings.width, q.settings.height);
    let ratio = |p| filmcraft_project::par_ratio(p) as f32;
    Ok(clips
        .into_iter()
        .filter_map(|clip| {
            let (track, i) = q.find_item(clip)?;
            let par = ratio(q.settings.par);
            let below = q.video_tracks.iter().take_while(|t| t.id != track).filter(|t| t.enabled);
            Some(Target {
                clip,
                size: s.project.source_size(i.item).unwrap_or(full),
                frame: Frame { w: full.0 as usize, h: full.1 as usize, par, clip_par: s.project.source_par(i.item).map_or(par, ratio) },
                alone: !below.flat_map(|t| &t.items).any(|o| o.enabled && o.start < i.end() && i.start < o.end()),
            })
        })
        .collect())
}

/// Position of `name` in `list` (case ignored), or the number itself.
fn pick(p: &Value, key: &str, list: &[&str], cmd: &str) -> Result<Option<u32>> {
    let Some(v) = p.get(key).filter(|v| !v.is_null()) else { return Ok(None) };
    let at = match (v.as_u64(), v.as_str()) {
        (Some(n), _) => usize::try_from(n).ok().filter(|n| *n < list.len()),
        (_, Some(name)) => list.iter().position(|l| l.eq_ignore_ascii_case(name.trim())),
        _ => None,
    };
    at.map(|n| Some(n as u32)).ok_or_else(|| bad(cmd, format!("`{key}` must be one of {list:?}")))
}

// ------------------------------------------------------------------ writing an effect

fn set(e: &mut EffectInstance, id: &str, v: ParamValue) {
    e.params.insert(id.to_string(), Param::new(v));
}

/// Put parameters back to their definitions' defaults, without keyframes. Returns how many
/// keyframes went.
fn clear(e: &mut EffectInstance, ids: &[&str]) -> usize {
    let Some(d) = e.def() else { return 0 };
    let mut gone = 0;
    for id in ids {
        if let Some(pd) = d.param(id) {
            gone += e.params.insert((*id).to_string(), Param::new(pd.default.clone())).map_or(0, |p| p.keyframes.len());
        }
    }
    gone
}

/// The clip's scene effect, added when it has none, and whether it was added. A new scene fills the
/// frame, so a Motion that only fitted the clip's own picture into it goes back to its defaults.
fn scene_of<'i>(i: &'i mut TrackItem, t: &Target) -> Result<(&'i mut EffectInstance, bool)> {
    let at = i.effects.iter().position(|e| e.effect == DEVICE_SCENE);
    let index = match at {
        Some(n) => n,
        None => {
            let def = find_effect(DEVICE_SCENE).ok_or_else(|| EngineError::Other("3D Device Scene is not available".into()))?;
            prepare_motion(i, (t.frame.w as u32, t.frame.h as u32), t.size);
            i.effects.push(def.instance());
            i.effects.len() - 1
        }
    };
    let e = i.effects.get_mut(index).ok_or_else(|| EngineError::Other("3D Device Scene is not available".into()))?;
    if at.is_none() && t.alone {
        set(e, "background", ParamValue::Choice(2));
    }
    e.enabled = true;
    Ok((e, at.is_none()))
}

/// Put a Motion without keyframes back to its defaults: the scene is as large as the frame, and a
/// scale chosen for the clip's own size would shrink the whole scene with it. An animated Motion is
/// the user's move and stays.
pub(crate) fn prepare_motion(i: &mut TrackItem, frame: (u32, u32), source: (u32, u32)) {
    if let Some(m) = i.effect_mut("motion").filter(|m| !m.is_animated()) {
        reset_params(m, None, frame, source, Tick::ZERO);
    }
}

fn edit_scenes(
    s: &mut Session,
    label: &str,
    targets: &[Target],
    mut f: impl FnMut(&mut EffectInstance, &TrackItem, &Target, bool) -> Result<()>,
) -> Result<()> {
    s.edit_sequence(label, |q, _, _| {
        for t in targets {
            let (_, i) = q.find_item_mut(t.clip).ok_or(filmcraft_edit::EditError::NoItem(t.clip))?;
            // timing only: the closure edits the effect while reading the clip's clock
            let clock = TrackItem { effects: Vec::new(), ..i.clone() };
            let (e, added) = scene_of(i, t)?;
            f(e, &clock, t, added)?;
        }
        Ok(())
    })
}

fn ids(targets: &[Target]) -> Vec<u64> {
    targets.iter().map(|t| t.clip.0).collect()
}

/// The targets that already show a device.
fn scenes(s: &Session, p: &Value, cmd: &str) -> Result<Vec<Target>> {
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let has = |c: ClipId| q.find_item(c).is_some_and(|(_, i)| i.effect(DEVICE_SCENE).is_some());
    let found: Vec<Target> = targets(s, p, cmd)?.into_iter().filter(|t| has(t.clip)).collect();
    if found.is_empty() { Err(bad(cmd, "none of the clips shows a 3D device; apply one first")) } else { Ok(found) }
}

// ------------------------------------------------------------------ commands

fn apply(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "device.apply";
    let device = pick(p, "device", DEVICES, CMD)?;
    let fit = pick(p, "fit", SCREEN_FITS, CMD)?;
    let background = pick(p, "background", BACKGROUNDS, CMD)?;
    let targets = targets(s, p, CMD)?;
    needs_model(s, &targets, device, CMD)?;
    let mut added = Vec::new();
    edit_scenes(s, "Put on 3D Device", &targets, |e, _, t, new| {
        // with no device named, a new scene takes one that suits the clip's shape
        let shape = t.size.0 as f64 / t.size.1.max(1) as f64;
        let device = device.or_else(|| new.then_some(if shape < 0.9 { 0 } else { LAPTOP }));
        for (id, v) in [("device", device), ("fit", fit), ("background", background)] {
            if let Some(v) = v {
                set(e, id, ParamValue::Choice(v));
            }
        }
        if new {
            added.push(t.clip.0);
        }
        Ok(())
    })?;
    Ok(json!({"clips": ids(&targets), "added": added}))
}

fn set_device(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "device.setDevice";
    let device = pick(p, "device", DEVICES, CMD)?.ok_or_else(|| bad(CMD, "need `device`"))?;
    let targets = scenes(s, p, CMD)?;
    needs_model(s, &targets, Some(device), CMD)?;
    edit_scenes(s, "Change 3D Device", &targets, |e, _, _, _| {
        set(e, "device", ParamValue::Choice(device));
        Ok(())
    })?;
    Ok(json!({"clips": ids(&targets), "device": DEVICES.get(device as usize)}))
}

/// "Your Own Model" is only a choice for clips that have one: without a file there is nothing to show.
fn needs_model(s: &Session, targets: &[Target], device: Option<u32>, cmd: &str) -> Result<()> {
    if device != Some(OWN_MODEL) {
        return Ok(());
    }
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let has = |t: &Target| {
        let e = q.find_item(t.clip).and_then(|(_, i)| i.effect(DEVICE_SCENE));
        e.and_then(|e| e.param(MODEL_FILE)).is_some_and(|p| matches!(&p.value, ParamValue::Text(f) if !f.trim().is_empty()))
    };
    if targets.iter().all(has) { Ok(()) } else { Err(bad(cmd, "choose the file of the model with device.setModel")) }
}

/// See [`poll`].
#[derive(Debug, Default)]
pub(crate) struct ModelFiles {
    /// When, and at which revision of the project.
    pub(crate) looked: Option<(web_time::Instant, u64)>,
    seen: Vec<device3d::ModelStamp>,
}

/// Look after every edit and once a second whether a model of the project was saved anew, went away or came back: the
/// pictures made with it before are not right any more, and a missing one is said.
pub(crate) fn poll(s: &mut Session) {
    let recently = |(t, revision): (web_time::Instant, u64)| revision == s.revision && t.elapsed() < std::time::Duration::from_secs(1);
    if s.model_files.looked.is_some_and(recently) {
        return;
    }
    s.model_files.looked = Some((web_time::Instant::now(), s.revision));
    let sequences = s.project.items.keys().filter_map(|id| s.project.sequence(*id));
    let effects = sequences.flat_map(|q| q.video_tracks.iter().flat_map(|t| t.items.iter().flat_map(|i| &i.effects)));
    let mut now: Vec<device3d::ModelStamp> = Vec::new();
    for m in effects.filter_map(device3d::model_stamp) {
        if !now.iter().any(|n| n.file == m.file) {
            now.push(m);
        }
    }
    let before = std::mem::replace(&mut s.model_files.seen, now.clone());
    if now.iter().any(|m| before.iter().any(|b| b.file == m.file && b != m)) {
        s.bump_view();
    }
    for m in now.iter().filter(|m| m.is_missing() && !before.contains(m)) {
        let name = std::path::Path::new(&m.file).file_name().unwrap_or_default().to_string_lossy().into_owned();
        s.error_toast("3D scene", format!("The 3D model “{name}” is missing. Until it is back, its clips are shown without it."));
    }
}

fn model_json(file: &str, m: &device3d::About) -> Value {
    let materials = m.materials.iter().enumerate().map(|(i, (name, n))| json!({"number": i + 1, "name": name, "triangles": n}));
    json!({
        "file": file,
        "triangles": m.triangles,
        "materials": materials.collect::<Vec<_>>(),
        "suggestedScreen": m.screen.map(|i| i + 1),
        "notes": m.notes,
    })
}

/// The path in `file` and what is in it. A model that cannot be used is an error in words.
fn model_p(p: &Value, cmd: &str) -> Result<(String, device3d::About)> {
    let file = str_p(p, "file").map(str::trim).filter(|f| !f.is_empty()).ok_or_else(|| bad(cmd, "need `file` (a .glb or .gltf model)"))?;
    // the project is opened from other folders than this one
    let file = std::path::absolute(file).map_or_else(|_| file.to_owned(), |p| p.to_string_lossy().into_owned());
    let about = device3d::about_model(&file).map_err(EngineError::Other)?;
    Ok((file, about))
}

fn describe_model(_: &mut Session, p: &Value) -> Result<Value> {
    let (file, about) = model_p(p, "device.describeModel")?;
    Ok(model_json(&file, &about))
}

/// Put the user's own model in the scenes of clips, with the clip on one of its materials.
fn set_model(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "device.setModel";
    let (file, about) = model_p(p, CMD)?;
    let names = || about.materials.iter().map(|m| m.0.as_str()).collect::<Vec<_>>();
    let screen = match p.get("screen") {
        None => about.screen,
        Some(Value::Null) => None,
        Some(v) => {
            let at = match (v.as_u64(), v.as_str()) {
                (Some(n), _) => usize::try_from(n).ok().and_then(|n| n.checked_sub(1)).filter(|n| *n < about.materials.len()),
                (_, Some(name)) => about.materials.iter().position(|m| m.0.eq_ignore_ascii_case(name.trim())),
                _ => None,
            };
            Some(at.ok_or_else(|| bad(CMD, format!("`screen` must be null, a number from 1, or one of {:?}", names())))?)
        }
    };
    let targets = targets(s, p, CMD)?;
    let mut added = Vec::new();
    edit_scenes(s, "Use 3D Model", &targets, |e, _, t, new| {
        set(e, "device", ParamValue::Choice(OWN_MODEL));
        set(e, MODEL_FILE, ParamValue::Text(file.clone()));
        set(e, MODEL_SCREEN, ParamValue::Float(screen.map_or(0.0, |n| n as f64 + 1.0)));
        if new {
            added.push(t.clip.0);
        }
        Ok(())
    })?;
    let mut v = model_json(&file, &about);
    (v["clips"], v["added"], v["screen"]) = (json!(ids(&targets)), json!(added), json!(screen.map(|n| about.materials[n].0.clone())));
    Ok(v)
}

fn reset_camera(s: &mut Session, p: &Value) -> Result<Value> {
    let targets = scenes(s, p, "device.resetCamera")?;
    let mut gone = 0;
    edit_scenes(s, "Reset 3D Camera", &targets, |e, _, _, _| {
        gone += clear(e, CAMERA_PARAMS);
        Ok(())
    })?;
    Ok(json!({"clips": ids(&targets), "keyframesRemoved": gone}))
}

fn reset_scene(s: &mut Session, p: &Value) -> Result<Value> {
    let targets = scenes(s, p, "device.resetScene")?;
    let mut gone = 0;
    edit_scenes(s, "Reset 3D Scene", &targets, |e, _, _, _| {
        let all: Vec<&str> =
            e.def().map(|d| d.params.iter().map(|p| p.id).filter(|id| !["device", MODEL_FILE, MODEL_SCREEN].contains(id)).collect()).unwrap_or_default();
        gone += clear(e, &all);
        Ok(())
    })?;
    Ok(json!({"clips": ids(&targets), "keyframesRemoved": gone}))
}

/// An sRGB hex colour as the project stores it.
fn hex(c: u32) -> ParamValue {
    let part = |shift: u32| ((c >> shift) & 0xff) as f32 / 255.0;
    ParamValue::Color([part(16), part(8), part(0), 1.0])
}

fn set_lighting(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "device.setLighting";
    let names: Vec<&str> = LIGHTING.iter().map(|l| l.name).collect();
    let n = pick(p, "lighting", &names, CMD)?.ok_or_else(|| bad(CMD, "need `lighting`"))?;
    let l = LIGHTING.get(n as usize).ok_or_else(|| bad(CMD, "no such lighting"))?;
    let targets = scenes(s, p, CMD)?;
    edit_scenes(s, "Set 3D Lighting", &targets, |e, _, _, _| {
        clear(e, LIGHT_PARAMS);
        l.values.iter().for_each(|(id, v)| set(e, id, ParamValue::Float(*v)));
        l.colors.iter().for_each(|(id, c)| set(e, id, hex(*c)));
        Ok(())
    })?;
    Ok(json!({"clips": ids(&targets), "lighting": l.name}))
}

fn set_finish(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "device.setFinish";
    let names: Vec<&str> = FINISHES.iter().map(|f| f.0).collect();
    let n = pick(p, "finish", &names, CMD)?.ok_or_else(|| bad(CMD, "need `finish`"))?;
    let (name, color, rough, metal) = *FINISHES.get(n as usize).ok_or_else(|| bad(CMD, "no such finish"))?;
    let targets = scenes(s, p, CMD)?;
    edit_scenes(s, "Set 3D Device Finish", &targets, |e, _, _, _| {
        set(e, "body_color", hex(color));
        set(e, "roughness", ParamValue::Float(rough));
        set(e, "metalness", ParamValue::Float(metal));
        Ok(())
    })?;
    Ok(json!({"clips": ids(&targets), "finish": name}))
}

/// `[left, top, right, bottom]` with room between its sides.
fn region(v: &Value) -> Option<[f32; 4]> {
    let a: Vec<f64> = v.as_array()?.iter().map(Value::as_f64).collect::<Option<_>>()?;
    let &[x0, y0, x1, y1] = a.as_slice() else { return None };
    (a.iter().all(|v| (0.0..=1.0).contains(v)) && x1 - x0 >= 0.01 && y1 - y0 >= 0.01).then_some([x0 as f32, y0 as f32, x1 as f32, y1 as f32])
}

fn focus(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "device.focus";
    const REGION: &str = "`region` must be [left, top, right, bottom] as fractions of the screen from 0 to 1, left before right and top before bottom";
    let rect = p.get("region").and_then(region).ok_or_else(|| bad(CMD, REGION))?;
    let seconds = f64_p(p, "duration").unwrap_or(1.0);
    if !(0.0..=3600.0).contains(&seconds) {
        return Err(bad(CMD, "`duration` must be from 0 to 3600 seconds"));
    }
    let fill = f64_p(p, "fill").unwrap_or(0.92).clamp(0.05, 1.0) as f32;
    let time = time_p(s, p, "").unwrap_or(s.playhead());
    let targets = scenes(s, p, CMD)?;
    edit_scenes(s, "Move 3D Camera to Region", &targets, |e, i, t, _| {
        let start = time.clamp(i.start, (i.end() - Tick(1)).max(i.start));
        let end = (start + Tick::from_seconds_f64(seconds)).min((i.end() - Tick(1)).max(i.start));
        let (from, to) = (i.effect_time_at(start), i.effect_time_at(end));
        let size = (t.size.0 as usize, t.size.1 as usize);
        let [yaw, pitch] = device3d::facing(e, to, &t.frame);
        let mut there = e.clone();
        for (id, v) in [("cam_yaw", yaw), ("cam_pitch", pitch)] {
            set(&mut there, id, ParamValue::Float(v));
        }
        let shot = device3d::focus(&there, to, size, &t.frame, rect, fill).ok_or_else(|| bad(CMD, "the device has no screen"))?;
        for (id, v) in [("cam_yaw", yaw), ("cam_pitch", pitch), ("cam_pan_x", shot.pan_x), ("cam_pan_y", shot.pan_y), ("cam_distance", shot.distance)] {
            let now = e.f64_at(id, from);
            // the short way round
            let v = if id == "cam_yaw" { v + ((now - v) / 360.0).round() * 360.0 } else { v };
            let prm = e.params.entry(id.to_string()).or_insert_with(|| Param::new(ParamValue::Float(now)));
            if from != to {
                prm.put_keyframe(from, ParamValue::Float(now));
            }
            prm.put_keyframe(to, ParamValue::Float(v));
            for k in prm.keyframes.iter_mut().filter(|k| k.time == from || k.time == to) {
                (k.interp, k.out_influence, k.in_influence) = (Interpolation::Bezier, 0.5, 0.6);
            }
        }
        Ok(())
    })?;
    Ok(json!({"clips": ids(&targets)}))
}

/// Hold the camera's present view with a keyframe on each of its parameters.
fn key_camera(s: &mut Session, p: &Value) -> Result<Value> {
    let time = time_p(s, p, "").unwrap_or(s.playhead());
    let targets = scenes(s, p, "device.keyCamera")?;
    edit_scenes(s, "Add 3D Camera Keyframe", &targets, |e, i, _, _| {
        let at = i.effect_time_at(time.clamp(i.start, (i.end() - Tick(1)).max(i.start)));
        for id in CAMERA_PARAMS {
            let now = ParamValue::Float(e.f64_at(id, at));
            let prm = e.params.entry((*id).to_string()).or_insert_with(|| Param::new(now.clone()));
            prm.put_keyframe(at, now);
            prm.keyframes.iter_mut().filter(|k| k.time == at).for_each(|k| k.interp = Interpolation::Bezier);
        }
        Ok(())
    })?;
    Ok(json!({"clips": ids(&targets)}))
}

// ------------------------------------------------------------------ presets

/// One point of a preset's move: seconds from the clip's start, value, and how long the move
/// lingers (0…1) arriving at it and leaving it.
#[derive(Clone, Copy, Debug)]
struct At(f64, f64, f64, f64);

/// A point the move glides through a stop at.
fn glide(t: f64, v: f64) -> At {
    At(t, v, 0.5, 0.5)
}
/// Leaves at once and lands softly on the next point.
fn launch(t: f64, v: f64) -> At {
    At(t, v, 0.5, 0.06)
}
fn land(t: f64, v: f64) -> At {
    At(t, v, 0.78, 0.4)
}

/// Writes one clip's part of a preset.
struct Rig<'a> {
    e: &'a mut EffectInstance,
    clock: Clock<'a>,
    /// The clip's picture in its own pixels, and the sequence frame.
    size: (usize, usize),
    frame: Frame,
    /// Length of the clip on the timeline.
    seconds: f64,
    /// App Walkthrough's regions.
    regions: &'a [[f32; 4]],
    /// Side by Side: which clip this is, and the size and place it gets.
    seat: Seat,
    keys: usize,
}

#[derive(Clone, Copy, Debug, Default)]
struct Seat {
    right: bool,
    scale: f64,
    x: f64,
    drop: f64,
}

/// A clip's own time; with no clip, a plain one that starts at zero.
#[derive(Clone, Copy)]
struct Clock<'a> {
    clip: Option<&'a TrackItem>,
    length: Tick,
}

impl Clock<'_> {
    /// Effect time `seconds` into the clip, never past its last frame.
    fn at(&self, seconds: f64) -> Tick {
        let t = Tick::from_seconds_f64(seconds).clamp(Tick::ZERO, (self.length - Tick(1)).max(Tick::ZERO));
        self.clip.map_or(t, |c| c.effect_time_at(c.start + t))
    }
}

impl Rig<'_> {
    /// Effect time `t` seconds into the clip.
    fn time(&self, t: f64) -> Tick {
        self.clock.at(t)
    }
    /// Replace a parameter with these keyframes.
    fn animate(&mut self, id: &str, points: &[At], interp: Interpolation) {
        let mut keys: Vec<Keyframe> = points
            .iter()
            .map(|At(t, v, arrive, leave)| Keyframe {
                interp,
                in_influence: *arrive,
                out_influence: *leave,
                ..Keyframe::new(self.time(*t), ParamValue::Float(*v))
            })
            .collect();
        // a reversed clip runs its media time backwards: so do its keyframes and their eases
        if keys.first().zip(keys.last()).is_some_and(|(a, b)| a.time > b.time) {
            keys.reverse();
            keys.iter_mut().for_each(|k| (k.in_influence, k.out_influence) = (k.out_influence, k.in_influence));
        }
        // points of a very short clip can share a frame: the later one wins
        keys.reverse();
        keys.dedup_by_key(|k| k.time);
        keys.reverse();
        let Some(value) = keys.first().map(|k| k.value.clone()) else { return };
        self.keys += keys.len();
        self.e.params.insert(id.to_string(), Param { value, keyframes: keys });
    }
    fn ease(&mut self, id: &str, points: &[At]) {
        self.animate(id, points, Interpolation::Bezier);
    }
    fn hold(&mut self, id: &str, v: f64) {
        set(self.e, id, ParamValue::Float(v));
    }
    /// Length of an opening move: `most` seconds, or a share of a short clip.
    fn opening(&self, most: f64) -> f64 {
        most.min(self.seconds * 0.6)
    }
    fn value(&self, id: &str) -> f64 {
        self.e.f64_at(id, self.time(0.0))
    }
}

fn reveal(r: &mut Rig<'_>) {
    let (t, end) = (r.opening(1.9), r.seconds);
    let light = r.value("brightness");
    r.hold("cam_pitch", 8.0);
    r.ease("rot_y", &[launch(0.0, -78.0), land(t, 0.0)]);
    r.ease("rot_x", &[launch(0.0, 16.0), land(t, 0.0)]);
    r.ease("pos_z", &[launch(0.0, -170.0), land(t, 0.0)]);
    r.ease("pos_y", &[launch(0.0, 14.0), land(t, 0.0)]);
    r.ease("brightness", &[glide(0.0, 0.0), glide(t * 0.45, 0.0), glide(t * 0.95, light)]);
    r.ease("cam_yaw", &[launch(0.0, 34.0), land(t, 20.0), glide(end, 9.0)]);
    r.ease("cam_distance", &[launch(0.0, 118.0), land(t, 102.0), glide(end, 95.0)]);
}

fn floating(r: &mut Rig<'_>) {
    // an even number of half swings, so the clip loops
    let halves = ((r.seconds / 1.9 / 2.0).round() as usize).clamp(1, 300) * 2;
    let step = r.seconds / halves as f64;
    let swing = |mid: f64, by: f64, every: usize| -> Vec<At> {
        (0..=halves / every).map(|i| glide(i as f64 * step * every as f64, if i % 2 == 0 { mid + by } else { mid - by })).collect()
    };
    r.hold("floor_gap", 9.0);
    r.hold("cam_pitch", 6.0);
    let (up, turn, lean, tip) = (swing(4.0, -2.6, 1), swing(0.0, 6.0, 2), swing(0.0, 2.2, 1), swing(0.0, 1.1, 2));
    r.ease("pos_y", &up);
    r.ease("rot_y", &turn);
    r.ease("rot_x", &lean);
    r.ease("rot_z", &tip);
    r.ease("cam_yaw", &[glide(0.0, 24.0), glide(r.seconds, 14.0)]);
}

fn turntable(r: &mut Rig<'_>) {
    let turns = (r.seconds / 9.0).round().clamp(1.0, 1000.0);
    r.hold("cam_yaw", 0.0);
    r.hold("cam_pitch", 12.0);
    r.animate("rot_y", &[glide(0.0, 0.0), glide(r.seconds, 360.0 * turns)], Interpolation::Linear);
}

/// The regions App Walkthrough visits when none are given: across a wide screen, down a tall one.
const WIDE_REGIONS: [[f32; 4]; 3] = [[0.02, 0.02, 0.52, 0.50], [0.46, 0.22, 0.98, 0.72], [0.16, 0.50, 0.66, 0.98]];
const TALL_REGIONS: [[f32; 4]; 3] = [[0.0, 0.03, 1.0, 0.36], [0.0, 0.34, 1.0, 0.67], [0.0, 0.64, 1.0, 0.97]];

fn walkthrough(r: &mut Rig<'_>) {
    let start = r.time(0.0);
    let (size, frame) = (r.size, r.frame);
    let tall = {
        let [w, h] = device3d::half_size(r.e, start, size, &frame);
        h > w * 1.2
    };
    let regions: Vec<[f32; 4]> = if r.regions.is_empty() { if tall { TALL_REGIONS } else { WIDE_REGIONS }.to_vec() } else { r.regions.to_vec() };
    // seconds: a look at the whole device, then a move and a stay per region, then back
    let n = regions.len() as f64;
    let still = (r.seconds * 0.10).min(0.9);
    let travel = ((r.seconds - 2.0 * still) / (2.2 * n + 1.0)).min(1.25);
    let stay = ((r.seconds - 2.0 * still - travel * (n + 1.0)) / n).max(0.0);
    let [yaw, pitch] = device3d::facing(r.e, start, &frame);
    let wide = [yaw + 20.0, pitch * 0.4 + 8.0, 0.0, 0.0, 100.0];
    let ids = ["cam_yaw", "cam_pitch", "cam_pan_x", "cam_pan_y", "cam_distance"];
    let mut path: [Vec<At>; 5] = std::array::from_fn(|k| vec![glide(0.0, wide[k]), glide(still, wide[k])]);
    let mut t = still;
    for (i, region) in regions.iter().enumerate() {
        let lean = if i % 2 == 0 { 1.0 } else { -1.0 };
        let mut there = r.e.clone();
        let (y, p) = (yaw + 9.0 * lean, pitch + 4.0 * lean);
        set(&mut there, "cam_yaw", ParamValue::Float(y));
        set(&mut there, "cam_pitch", ParamValue::Float(p));
        let Some(shot) = device3d::focus(&there, start, size, &frame, *region, 0.90) else { return };
        t += travel;
        // while it stays, the camera drifts a little closer and squarer
        let arrive = [y, p, shot.pan_x, shot.pan_y, shot.distance];
        let leave = [y - 3.0 * lean, p, shot.pan_x, shot.pan_y, shot.distance * 0.965];
        for k in 0..5 {
            path[k].push(glide(t, arrive[k]));
            path[k].push(glide(t + stay, leave[k]));
        }
        t += stay;
    }
    for k in 0..5 {
        path[k].push(glide(t + travel, wide[k]));
        r.ease(ids[k], &path[k]);
    }
}

fn beside(r: &mut Rig<'_>) {
    let (seat, t, end) = (r.seat, r.opening(1.6), r.seconds);
    let side = if seat.right { -1.0 } else { 1.0 };
    r.hold("cam_yaw", 0.0);
    r.hold("cam_pitch", 7.0);
    r.hold("scale", seat.scale);
    r.hold("pos_x", seat.x);
    // the smaller device stands on the same floor as the larger one
    r.hold("pos_y", -seat.drop);
    r.hold("floor_gap", seat.drop);
    r.ease("rot_y", &[launch(0.0, 46.0 * side), land(t, 15.0 * side), glide(end, 9.0 * side)]);
    r.ease("pos_z", &[launch(0.0, -60.0), land(t, 0.0)]);
    r.ease("cam_distance", &[launch(0.0, 112.0), land(t, 102.0), glide(end, 97.0)]);
}

fn laptop_open(r: &mut Rig<'_>) {
    let (t, end) = (r.opening(2.2), r.seconds);
    let light = r.value("brightness");
    let open = match r.value("lid_angle") {
        a if a > 45.0 => a,
        _ => 108.0,
    };
    r.ease("lid_angle", &[glide(0.0, 0.0), glide(t, open)]);
    r.ease("brightness", &[glide(0.0, 0.0), glide(t * 0.5, 0.0), glide(t, light)]);
    r.ease("cam_pitch", &[glide(0.0, 34.0), glide(t, 11.0)]);
    r.ease("cam_yaw", &[glide(0.0, -34.0), glide(t, 14.0), glide(end, 22.0)]);
    r.ease("cam_distance", &[glide(0.0, 116.0), glide(t, 100.0), glide(end, 93.0)]);
}

/// The parameters a preset owns: put back first, so one preset never stacks on another.
fn before_preset(e: &mut EffectInstance, start: Tick) {
    let keep: Vec<(&str, f64)> = [("brightness", 100.0), ("lid_angle", 108.0)]
        .into_iter()
        .map(|(id, whole)| {
            // an earlier preset animated it up to the user's value
            let v = match e.param(id) {
                Some(p) if p.is_animated() => p.keyframes.iter().filter_map(|k| k.value.as_f64()).fold(f64::NEG_INFINITY, f64::max),
                _ => e.f64_at(id, start),
            };
            (id, if v.is_finite() && v > 0.0 { v } else { whole })
        })
        .collect();
    clear(e, CAMERA_PARAMS);
    clear(e, PLACEMENT_PARAMS);
    clear(e, &["floor_gap"]);
    for (id, v) in keep {
        set(e, id, ParamValue::Float(v));
    }
}

fn apply_preset(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "device.applyPreset";
    let names: Vec<&str> = PRESETS.iter().map(|p| p.name).collect();
    let n = pick(p, "preset", &names, CMD)?.ok_or_else(|| bad(CMD, "need `preset`"))?;
    let preset = PRESETS.get(n as usize).ok_or_else(|| bad(CMD, "no such preset"))?;
    let device = pick(p, "device", DEVICES, CMD)?.or(preset.device);
    let regions: Vec<[f32; 4]> = match p.get("regions").filter(|v| !v.is_null()) {
        None => Vec::new(),
        Some(v) => v
            .as_array()
            .filter(|a| (1..=24).contains(&a.len()))
            .and_then(|a| a.iter().map(region).collect())
            .ok_or_else(|| bad(CMD, "`regions` must list 1 to 24 rectangles [left, top, right, bottom] as fractions of the screen from 0 to 1"))?,
    };
    let clips = targets(s, p, CMD)?;
    needs_model(s, &clips, device, CMD)?;
    if preset.clips == 2 && clips.len() != 2 {
        return Err(bad(CMD, format!("{} needs two video clips selected; {} are", preset.name, clips.len())));
    }
    let label = format!("3D Preset: {}", preset.name);
    let mut keys = 0;
    s.edit_group(&label, |s| {
        if preset.clips == 2 {
            play_together(s, &clips)?;
        }
        // the clips may have moved to tracks of their own
        let clips = if preset.clips == 2 { targets(s, &json!({"clips": ids(&clips)}), CMD)? } else { clips };
        let seats = if preset.clips == 2 { seats(s, &clips, device) } else { Vec::new() };
        edit_scenes(s, &label, &clips, |e, clock, t, added| {
            let start = clock.effect_time_at(clock.start);
            if let Some(d) = device {
                set(e, "device", ParamValue::Choice(d));
            } else if added {
                set(e, "device", ParamValue::Choice(suited(t.size)));
            }
            before_preset(e, start);
            let seat = seats.iter().find(|x| x.0 == t.clip).map(|x| x.1).unwrap_or_default();
            let mut rig = Rig {
                e,
                clock: Clock { clip: Some(clock), length: clock.duration },
                size: (t.size.0 as usize, t.size.1 as usize),
                frame: t.frame,
                seconds: clock.duration.seconds().max(1e-3),
                regions: &regions,
                seat,
                keys: 0,
            };
            (preset.write)(&mut rig);
            keys += rig.keys;
            Ok(())
        })
    })?;
    Ok(json!({"clips": ids(&targets(s, p, CMD)?), "preset": preset.name, "keyframes": keys}))
}

/// What a preset looks like on a six second clip: one scene, or the two of Side by Side, and a time
/// that shows it well. The Device Studio draws its preset pictures from this.
pub fn preset_sample(preset: &Preset, device: u32) -> (Vec<EffectInstance>, Tick) {
    let length = Tick::from_seconds_f64(6.0);
    let frame = Frame::new(1920, 1080);
    let scene = |device: u32, seat: Seat| {
        let mut e = find_effect(DEVICE_SCENE)?.instance();
        set(&mut e, "device", ParamValue::Choice(preset.device.unwrap_or(device)));
        let mut rig = Rig { e: &mut e, clock: Clock { clip: None, length }, size: (1440, 900), frame, seconds: 6.0, regions: &[], seat, keys: 0 };
        (preset.write)(&mut rig);
        Some(e)
    };
    let quarter = 50.0 * 16.0 / 9.0 / 2.0;
    let scenes: Vec<EffectInstance> = if preset.clips == 2 {
        let pair = [(LAPTOP, false), (0, true)].map(|(device, right)| {
            let mut e = find_effect(DEVICE_SCENE)?.instance();
            set(&mut e, "device", ParamValue::Choice(device));
            let [hw, hh] = device3d::half_size(&e, Tick::ZERO, (1440, 900), &frame);
            Some((device, right, (quarter * 0.86 / hw).min(1.0), hh))
        });
        let tallest = pair.iter().flatten().map(|p| p.2 * p.3).fold(0.0, f64::max);
        pair.into_iter()
            .flatten()
            .filter_map(|(d, right, k, hh)| {
                scene(d, Seat { right, scale: k * 100.0, x: if right { quarter } else { -quarter } * 0.96, drop: tallest - hh * k })
            })
            .collect()
    } else {
        scene(device, Seat::default()).into_iter().collect()
    };
    let at = match preset.name {
        "Reveal" => 0.55,
        "Turntable" => 0.7,
        "Laptop Open" => 1.0,
        "App Walkthrough" => 2.4,
        _ => 2.6,
    };
    (scenes, Tick::from_seconds_f64(at))
}

/// The device that suits a clip's shape: tall ones a phone, the rest a laptop.
fn suited(size: (u32, u32)) -> u32 {
    if f64::from(size.0) / f64::from(size.1.max(1)) < 0.9 { 0 } else { LAPTOP }
}

/// Make two clips play at the same time: when they do not overlap, the later one moves to a new
/// track above and starts with the earlier one, its linked sound with it.
fn play_together(s: &mut Session, clips: &[Target]) -> Result<()> {
    let [a, b] = clips else { return Ok(()) };
    let moves = {
        let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
        let (Some((_, first)), Some((_, second))) = (q.find_item(a.clip), q.find_item(b.clip)) else { return Ok(()) };
        if second.start < first.end() {
            return Ok(());
        }
        let shift = first.start - second.start;
        let with: Vec<(u64, Tick)> = q
            .all_tracks()
            .flat_map(|t| &t.items)
            .filter(|i| i.id == second.id || second.link.is_some() && i.link == second.link)
            .map(|i| (i.id.0, i.start + shift))
            .collect();
        with.into_iter().map(|(id, at)| json!({"clip": id, "track": "new", "time": at.0})).collect::<Vec<_>>()
    };
    let mv = crate::commands::find("timeline.move").ok_or_else(|| EngineError::Other("clips cannot be moved".into()))?;
    (mv.run)(s, &json!({"moves": moves, "linked": false})).map(|_| ())
}

/// Sizes and places for two devices: each centred in its half of the frame, as large as fits, both
/// standing on one floor. The earlier (or lower) clip is on the left.
fn seats(s: &Session, clips: &[Target], device: Option<u32>) -> Vec<(ClipId, Seat)> {
    let Some(q) = s.active_sequence() else { return Vec::new() };
    let sized: Vec<(ClipId, f64, f64, f64)> = clips
        .iter()
        .filter_map(|t| {
            let (_, i) = q.find_item(t.clip)?;
            let mut e = match i.effect(DEVICE_SCENE) {
                Some(e) => e.clone(),
                None => {
                    let mut e = find_effect(DEVICE_SCENE)?.instance();
                    set(&mut e, "device", ParamValue::Choice(suited(t.size)));
                    e
                }
            };
            if let Some(d) = device {
                set(&mut e, "device", ParamValue::Choice(d));
            }
            let [hw, hh] = device3d::half_size(&e, i.effect_time_at(i.start), (t.size.0 as usize, t.size.1 as usize), &t.frame);
            // half the frame's width in percent of its height
            let quarter = 50.0 * t.frame.w as f64 * f64::from(t.frame.par) / t.frame.h.max(1) as f64 / 2.0;
            let k = (quarter * 0.86 / hw.max(1e-3)).min(1.0);
            Some((t.clip, k, hh * k, quarter))
        })
        .collect();
    let tallest = sized.iter().map(|x| x.2).fold(0.0, f64::max);
    sized
        .iter()
        .enumerate()
        .map(|(n, &(clip, k, hh, quarter))| {
            let right = n == 1;
            (clip, Seat { right, scale: k * 100.0, x: if right { quarter * 0.96 } else { -quarter * 0.96 }, drop: tallest - hh })
        })
        .collect()
}
