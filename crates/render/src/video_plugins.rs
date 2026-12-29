//! Video plug-ins on clips: the interface a plug-in system implements, and the effect that runs one.
//!
//! Like [`crate::audio_fx::plugins`] this crate knows nothing about a particular system; the program
//! hands one over with [`set_host`] (`filmcraft-platform` has the one for OpenFX). The picture that
//! goes in is the clip's layer as it is at that place in the stack of effects, and the one that comes
//! out takes its place. When a plug-in is missing or fails, the picture goes on unchanged and the
//! failure is on [`problems`] under the plug-in's name.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};

use filmcraft_project::effect::plugin::{self, PluginRecord, intern};
use filmcraft_project::{EffectDef, EffectInstance, EffectKind, ParamDef, ParamKind, ParamValue};
use filmcraft_time::Tick;

pub use crate::audio_fx::plugins::PluginError;
use crate::effects::FxCtx;
use crate::image::Image;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VideoPluginInfo {
    /// The effect id ([`plugin::video_effect_id`]).
    pub id: String,
    pub name: String,
    pub version: String,
    /// The folder the plug-in wants to be listed in, `Maker/Colour`.
    pub group: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum VideoParamKind {
    Number {
        min: f64,
        max: f64,
        soft_min: f64,
        soft_max: f64,
        unit: String,
        decimals: u8,
    },
    Switch,
    Choice(Vec<String>),
    Color,
    /// In full-resolution pixels of the clip, from its top left corner.
    Point,
    Angle,
    Text,
}

#[derive(Clone, Debug, PartialEq)]
pub struct VideoParam {
    /// Stored in projects: the plug-in's own name for it, with `:x`, `:y` or `:z` for one of several numbers.
    pub id: String,
    pub label: String,
    pub group: Option<String>,
    pub kind: VideoParamKind,
    pub default: ParamValue,
    pub animatable: bool,
}

/// What opening a plug-in tells about it.
#[derive(Clone, Debug, PartialEq)]
pub struct VideoPluginDescription {
    pub info: VideoPluginInfo,
    pub params: Vec<VideoParam>,
    /// Names of controls that have no counterpart here (buttons, curves, custom ones).
    pub left_out: Vec<String>,
    /// It asks for other frames of the clip.
    pub temporal: bool,
}

/// One picture to make.
pub struct Job<'a> {
    pub effect: &'a EffectInstance,
    /// Media time the parameters are read at.
    pub t: Tick,
    pub input: &'a Image,
    /// Working pixels for each full-resolution pixel of the clip.
    pub scale: f64,
    /// Seconds from the start of the clip, and how long the clip is.
    pub seconds: f64,
    pub length: f64,
    pub frame_rate: f64,
    /// The clip's layer this many seconds from now, at the size of `input`.
    pub frame: &'a dyn Fn(f64) -> Option<Image>,
    /// An export, which can wait; otherwise somebody looks at the monitor.
    pub offline: bool,
}

/// A plug-in system.
pub trait VideoPluginHost: Send + Sync {
    /// The filters on this computer, by group and name. Does not open any.
    fn list(&self) -> Vec<VideoPluginInfo>;
    /// Look for plug-ins again.
    fn rescan(&self) -> Vec<VideoPluginInfo>;
    /// It is still looking, so the list may be short of some.
    fn searching(&self) -> bool;
    /// Plug-in files that could not be read, and why.
    fn unreadable(&self) -> Vec<(String, String)>;
    fn describe(&self, id: &str) -> Result<VideoPluginDescription, PluginError>;
    /// The new picture, of the size of the input; `None` when the plug-in changes nothing.
    fn render(&self, job: &Job) -> Result<Option<Image>, PluginError>;
}

static HOST: RwLock<Option<Arc<dyn VideoPluginHost>>> = RwLock::new(None);

/// Set the plug-in system (once, when the program starts).
pub fn set_host(host: Option<Arc<dyn VideoPluginHost>>) {
    let resolver = host.clone().map(|h| -> plugin::Resolver {
        Arc::new(move |id| match h.describe(id) {
            Ok(d) => Some(definition(&d)),
            Err(e) => {
                log::warn!("video plug-in {id} {e}");
                lock(&BOARD).unopened.insert(id.to_owned(), e);
                None
            }
        })
    });
    *HOST.write().unwrap_or_else(PoisonError::into_inner) = host;
    *lock(&BOARD) = Board::default();
    plugin::set_video_resolver(resolver);
}

pub fn host() -> Option<Arc<dyn VideoPluginHost>> {
    HOST.read().unwrap_or_else(PoisonError::into_inner).clone()
}

/// Look for plug-ins again: new ones are listed, ones that were missing or failed are tried again.
pub fn rescan() -> Vec<VideoPluginInfo> {
    let Some(h) = host() else { return Vec::new() };
    let list = h.rescan();
    plugin::forget(plugin::is_video);
    let mut b = lock(&BOARD);
    b.problems.clear();
    b.unopened.clear();
    list
}

/// The folder of the Effects panel for a plug-in of `group`.
pub fn category(group: &str) -> &'static [&'static str] {
    static FOLDERS: Mutex<Vec<&'static [&'static str]>> = Mutex::new(Vec::new());
    let name = group.split(['/', '\\']).map(str::trim).filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" / ");
    let name = if name.is_empty() { "OpenFX".to_owned() } else { name };
    let mut g = lock(&FOLDERS);
    if let Some(f) = g.iter().find(|f| f[1] == name) {
        return f;
    }
    let new: &'static [&'static str] = Box::leak(Box::new(["Video Effects", intern(&name)]));
    g.push(new);
    new
}

fn definition(d: &VideoPluginDescription) -> (EffectDef, PluginRecord) {
    let params = d
        .params
        .iter()
        .map(|p| ParamDef {
            id: intern(&p.id),
            label: intern(&p.label),
            kind: match &p.kind {
                VideoParamKind::Number { min, max, soft_min, soft_max, unit, decimals } => {
                    ParamKind::Float { min: *min, max: *max, soft_min: *soft_min, soft_max: *soft_max, unit: intern(unit), decimals: *decimals }
                }
                VideoParamKind::Switch => ParamKind::Bool,
                VideoParamKind::Choice(names) => ParamKind::Choice(plugin::intern_list(names)),
                VideoParamKind::Color => ParamKind::Color,
                VideoParamKind::Point => ParamKind::Point,
                VideoParamKind::Angle => ParamKind::Angle,
                VideoParamKind::Text => ParamKind::Text,
            },
            default: p.default.clone(),
            animatable: p.animatable,
            group: p.group.as_deref().map(intern),
        })
        .collect();
    let def = EffectDef {
        id: intern(&d.info.id),
        name: intern(&d.info.name),
        kind: EffectKind::Video,
        category: category(&d.info.group),
        params,
        intrinsic: false,
        accelerated: false,
        float32: false,
        yuv: false,
    };
    let record = PluginRecord { name: d.info.name.clone(), maker: d.info.group.clone(), version: d.info.version.clone(), ..Default::default() };
    (def, record)
}

// ------------------------------------------------------------------------------------- problems

/// A plug-in that did not change the picture although it should have.
#[derive(Clone, Debug, PartialEq)]
pub struct Problem {
    pub id: String,
    pub name: String,
    pub error: PluginError,
    /// How many times in a row it happened; 0 once it worked again.
    pub count: u32,
    /// How many pictures were made without it since it got its last chance.
    pub pictures: u32,
    /// Grows with every report, so a caller can tell what is new.
    pub serial: u64,
}

impl Problem {
    /// The plug-in is not asked again until [`retry`].
    pub fn bypassed(&self) -> bool {
        match self.error {
            PluginError::Crashed => self.count > 1,
            // whoever waited for nothing once must not wait again for every picture
            PluginError::TimedOut => self.count > 0,
            _ => false,
        }
    }
    /// What happened and what it means for the picture.
    pub fn message(&self) -> String {
        let after = match self.error {
            PluginError::Missing => "The picture passes through unchanged, and its settings are kept.",
            _ if self.bypassed() => "It is bypassed until you choose Try Again.",
            _ => "The picture passes through unchanged.",
        };
        let what = match self.error {
            PluginError::NotFinite => "sent a picture that is not valid".to_owned(),
            _ => self.error.to_string(),
        };
        format!("{} {what}. {after}", self.name)
    }
    /// The same for the report of an export, where some pictures may have it and others not.
    pub fn report(&self) -> String {
        match self.pictures {
            0 | 1 => format!("{} One picture was made without it.", self.message()),
            n => format!("{} {n} pictures were made without it.", self.message()),
        }
    }
}

#[derive(Default)]
struct Board {
    problems: BTreeMap<String, Problem>,
    unopened: HashMap<String, PluginError>,
}

static BOARD: std::sync::LazyLock<Mutex<Board>> = std::sync::LazyLock::new(Mutex::default);
static SERIAL: AtomicU64 = AtomicU64::new(0);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Every plug-in with a problem, by id.
pub fn problems() -> Vec<Problem> {
    lock(&BOARD).problems.values().cloned().collect()
}

/// The serial of the newest report (0 before the first).
pub fn last_serial() -> u64 {
    SERIAL.load(Ordering::Acquire)
}

/// Why the plug-in could not be opened, if that was tried and failed.
pub fn unopened(id: &str) -> Option<PluginError> {
    lock(&BOARD).unopened.get(id).cloned()
}

/// Give a plug-in that is bypassed a new chance.
pub fn retry(id: &str) {
    let mut b = lock(&BOARD);
    b.problems.remove(id);
    b.unopened.remove(id);
}

fn report(e: &EffectInstance, error: PluginError) {
    let named = e.plugin.as_ref().map(|p| p.name.clone()).filter(|n| !n.is_empty());
    let name = named.unwrap_or_else(|| e.effect.clone());
    let mut b = lock(&BOARD);
    let before = b.problems.get(&e.effect);
    let count = before.filter(|p| p.error == error).map_or(0, |p| p.count) + 1;
    let pictures = before.map_or(0, |p| p.pictures).saturating_add(1);
    let serial = SERIAL.fetch_add(1, Ordering::AcqRel) + 1;
    let p = Problem { id: e.effect.clone(), name, error, count, pictures, serial };
    if count == 1 {
        log::warn!("video plug-in: {}", p.message());
    }
    b.problems.insert(e.effect.clone(), p);
}

// ------------------------------------------------------------------------------------- the effect

/// Run the plug-in `e` on `img`, or leave `img` as it is and say why on [`problems`].
pub(crate) fn apply(img: &mut Image, e: &EffectInstance, cx: &FxCtx) {
    if let Some(p) = lock(&BOARD).problems.get_mut(&e.effect).filter(|p| p.bypassed()) {
        p.pictures = p.pictures.saturating_add(1);
        // an export that starts now has to hear of it as well
        p.serial = SERIAL.fetch_add(1, Ordering::AcqRel) + 1;
        return;
    }
    let Some(host) = host() else {
        report(e, PluginError::Missing);
        return;
    };
    let frame = |dt: f64| cx.env?.frame(dt, e);
    let job = Job {
        effect: e,
        t: cx.t,
        input: img,
        scale: f64::from(cx.mask_scale).max(1e-6),
        seconds: cx.env.map_or(cx.seconds, |v| v.clip_offset()),
        length: cx.env.map_or(cx.seconds + 1.0, |v| v.clip_seconds()),
        frame_rate: cx.frame_rate.max(1.0),
        frame: &frame,
        offline: crate::audio_fx::plugins::mode() == crate::audio_fx::plugins::Mode::Offline,
    };
    match host.render(&job) {
        Ok(None) => works(&e.effect),
        Ok(Some(new)) if (new.w, new.h) == (img.w, img.h) && new.px.iter().all(|x| x.is_finite()) => {
            works(&e.effect);
            *img = new;
        }
        Ok(Some(_)) => report(e, PluginError::NotFinite),
        Err(error) => report(e, error),
    }
}

/// An earlier failure is over. It stays on the list: a picture was made without the plug-in, and the
/// export it belongs to has to say so.
fn works(id: &str) {
    if let Some(p) = lock(&BOARD).problems.get_mut(id) {
        p.count = 0;
    }
}

#[cfg(test)]
#[path = "video_plugins_tests.rs"]
mod tests;
