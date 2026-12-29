//! What the helper process does for the host: describe the effects of a file, and make pictures with one.

use std::ffi::CString;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::PoisonError;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::memory::Shared;
use super::plug::{Instance, Kind, Module, Need, Project};
use super::suites::{Param, Picture, Shape, Track, shape};
use crate::plugin_process::Refusal;

/// The value of a parameter for one picture.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Set {
    pub name: String,
    pub now: Vec<f64>,
    pub text: Option<String>,
    pub keys: Vec<f64>,
    pub samples: Vec<(f64, Vec<f64>)>,
}

#[derive(Serialize, Deserialize)]
pub enum Ask {
    /// The effects in a file, and the ones that cannot be used with the reason.
    Classes { path: PathBuf },
    /// Everything an effect says about itself.
    Describe { path: PathBuf, name: String, major: u32 },
    /// Get ready for the picture at `time`: which frames does it take?
    Prepare { path: PathBuf, name: String, major: u32, about: Size, time: f64, sets: Vec<Set> },
    /// Make it. The memory holds the new picture first, then the frame at the time, then the frames
    /// that were asked for, each `slot` bytes long.
    Render { memory: String, bytes: usize, slot: usize, time: f64, frames: Vec<f64> },
}

/// [`Project`] as the messages carry it.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Size {
    pub width: u32,
    pub height: u32,
    pub scale: f64,
    pub length: f64,
    pub rate: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Class {
    pub name: String,
    pub major: u32,
    pub minor: u32,
    pub label: String,
    pub group: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Classes {
    pub usable: Vec<Class>,
    /// Name, and the end of a sentence that starts with it.
    pub others: Vec<(String, String)>,
}

/// A parameter as the plug-in describes it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Said {
    pub name: String,
    /// `Double2D` and the like.
    pub kind: String,
    pub label: String,
    pub parent: String,
    pub secret: bool,
    pub animates: bool,
    pub default: Vec<f64>,
    pub text: String,
    pub min: Vec<f64>,
    pub max: Vec<f64>,
    pub display_min: Vec<f64>,
    pub display_max: Vec<f64>,
    pub digits: i32,
    /// `Scale`, `Angle`, `XYAbsolute` and the like.
    pub double: String,
    /// The default is a part of the picture's size and not a number of pixels.
    pub normalised: bool,
    pub options: Vec<String>,
    /// The names a `StrChoice` is stored as.
    pub enums: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Described {
    pub params: Vec<Said>,
    pub temporal: bool,
}

/// What a picture takes. `None`: the plug-in changes nothing.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Needs {
    pub frames: Option<Vec<f64>>,
    /// Bytes of a pixel: 16 for float, 8 for 16-bit, 4 for 8-bit.
    pub pixel: usize,
}

fn said(p: &Param) -> Said {
    let numbers = |n: &str| p.props.numbers(&format!("OfxParamProp{n}"));
    let short = |s: String, start: &str| s.strip_prefix(start).map(str::to_owned).unwrap_or(s);
    let label = ["OfxPropLabel", "OfxPropLongLabel", "OfxPropShortLabel"].iter().map(|n| p.props.text(n)).find(|l| !l.trim().is_empty());
    // JSON has no infinity, and nobody has a slider that long
    let held = |v: Vec<f64>| v.into_iter().map(|x| if x.is_nan() { 0.0 } else { x.clamp(-1e12, 1e12) }).collect::<Vec<_>>();
    Said {
        name: p.name.clone(),
        kind: short(p.kind.clone(), "OfxParamType"),
        label: label.unwrap_or_else(|| p.name.clone()),
        parent: p.props.text("OfxParamPropParent"),
        secret: p.props.flag("OfxParamPropSecret"),
        animates: p.props.flag("OfxParamPropAnimates"),
        default: held(numbers("Default")),
        text: p.props.text("OfxParamPropDefault"),
        min: held(numbers("Min")),
        max: held(numbers("Max")),
        display_min: held(numbers("DisplayMin")),
        display_max: held(numbers("DisplayMax")),
        digits: p.props.number("OfxParamPropDigits", 0).unwrap_or(2.0) as i32,
        double: short(p.props.text("OfxParamPropDoubleType"), "OfxParamDoubleType"),
        normalised: p.props.text("OfxParamPropDefaultCoordinateSystem") == "OfxParamCoordinatesNormalised",
        options: p.props.texts("OfxParamPropChoiceOption"),
        enums: p.props.texts("OfxParamPropChoiceEnum"),
    }
}

fn track(s: Set) -> (String, Track) {
    let text = CString::new(s.text.unwrap_or_default().replace('\0', "")).unwrap_or_default();
    (s.name, Track { now: s.now, text, keys: s.keys, samples: s.samples })
}

/// Files, effects and one instance that stay open between pictures: opening them is the slow part.
#[derive(Default)]
pub struct Service {
    // the instance goes before the effect it is of, and that before its file
    instance: Option<(String, u32, Instance)>,
    kinds: Vec<Rc<Kind>>,
    module: Option<(PathBuf, Module)>,
    memory: Option<Shared>,
}

fn json(v: Result<impl Serialize, Refusal>) -> serde_json::Result<Value> {
    serde_json::to_value(v)
}

impl Service {
    pub fn answer(&mut self, ask: Ask) -> serde_json::Result<Value> {
        match ask {
            Ask::Classes { path } => json(self.classes(path)),
            Ask::Describe { path, name, major } => json(self.describe(path, &name, major)),
            Ask::Prepare { path, name, major, about, time, sets } => json(self.prepare(path, &name, major, about, time, sets)),
            Ask::Render { memory, bytes, slot, time, frames } => json(self.render(&memory, bytes, slot, time, &frames)),
        }
    }

    fn module(&mut self, path: PathBuf) -> Result<&Module, Refusal> {
        if self.module.as_ref().is_none_or(|m| m.0 != path) {
            self.instance = None;
            self.kinds.clear();
            self.module = None;
            let m = Module::load(&path)?;
            return Ok(&self.module.insert((path, m)).1);
        }
        self.module.as_ref().map(|m| &m.1).ok_or(Refusal::Missing)
    }

    fn kind(&mut self, path: PathBuf, name: &str, major: u32) -> Result<Rc<Kind>, Refusal> {
        // this empties the list when the file is another one, so what is in it then is of this file
        self.module(path)?;
        if let Some(k) = self.kinds.iter().find(|k| k.name == name && k.version().0 == major) {
            return Ok(k.clone());
        }
        let k = Rc::new(self.module.as_ref().ok_or(Refusal::Missing)?.1.open(name, major)?);
        self.kinds.push(k.clone());
        Ok(k)
    }

    fn classes(&mut self, path: PathBuf) -> Result<Classes, Refusal> {
        let mut c = Classes::default();
        for (name, kind) in self.module(path)?.open_all() {
            match kind {
                Ok(k) => {
                    let label = [&k.described, &k.about].iter().map(|e| e.props.text("OfxPropLabel")).find(|l| !l.trim().is_empty());
                    let (major, minor) = k.version();
                    let group = k.about.props.text("OfxImageEffectPluginPropGrouping");
                    c.usable.push(Class { label: label.unwrap_or_else(|| name.clone()), name, major, minor, group });
                }
                Err(Refusal::Missing) => c.others.push((name, "could not be opened".into())),
                Err(Refusal::Unsupported(why)) => c.others.push((name, format!("cannot be used here: {why}"))),
                Err(Refusal::Failed(why)) => c.others.push((name, format!("reported an error: {why}"))),
            }
        }
        Ok(c)
    }

    fn describe(&mut self, path: PathBuf, name: &str, major: u32) -> Result<Described, Refusal> {
        let k = self.kind(path, name, major)?;
        let params = k.described.params.lock().unwrap_or_else(PoisonError::into_inner).iter().map(|p| said(p)).collect();
        Ok(Described { params, temporal: k.temporal() })
    }

    fn prepare(&mut self, path: PathBuf, name: &str, major: u32, size: Size, time: f64, sets: Vec<Set>) -> Result<Needs, Refusal> {
        let about = Project { width: f64::from(size.width), height: f64::from(size.height), scale: size.scale, length: size.length, rate: size.rate };
        if size.width == 0 || size.height == 0 || size.scale.is_nan() || size.scale <= 0.0 {
            return Err(Refusal::Unsupported("the picture is empty".into()));
        }
        let kind = self.kind(path, name, major)?;
        let pixel = kind.depth.1;
        let same = |i: &(String, u32, Instance)| i.0 == name && i.1 == major && i.2.about == about;
        if !self.instance.as_ref().is_some_and(same) {
            // the old one is closed before the new one is made: some plug-ins allow only one
            self.instance = None;
            self.instance = Some((name.to_owned(), major, kind.instance(about)?));
        }
        let Some((_, _, i)) = &self.instance else { return Err(Refusal::Missing) };
        i.set(sets.into_iter().map(track).collect());
        Ok(match i.need(time)? {
            Need::Nothing => Needs { frames: None, pixel },
            Need::Frames(f) => Needs { frames: Some(f), pixel },
        })
    }

    fn render(&mut self, memory: &str, bytes: usize, slot: usize, time: f64, frames: &[f64]) -> Result<(), Refusal> {
        let Some((_, _, i)) = &self.instance else { return Err(Refusal::Failed("it is not open".into())) };
        if self.memory.as_ref().is_none_or(|m| m.name() != memory || m.len() != bytes) {
            self.memory = None;
            let m = Shared::attach(memory, bytes).map_err(|e| Refusal::Failed(format!("the picture did not reach it: {e}")))?;
            self.memory = Some(m);
        }
        let Some(m) = &mut self.memory else { return Err(Refusal::Missing) };
        // every slot has to be inside the memory: the plug-in is given its bare address
        let whole = i.bytes().filter(|n| *n <= slot).and_then(|_| slot.checked_mul(frames.len() + 2));
        if whole.is_none_or(|n| n > bytes) {
            return Err(Refusal::Failed("the picture did not reach it whole".into()));
        }
        let start = m.bytes().as_mut_ptr() as usize;
        let at = |n: usize, time: f64| Picture { time, data: start + n * slot };
        let source = std::iter::once(time).chain(frames.iter().copied()).enumerate().map(|(n, t)| at(n + 1, t)).collect();
        i.render(time, source, at(0, time))
    }
}

/// Whether a parameter of this kind has a value to set.
pub fn has_value(kind: &str) -> bool {
    shape(&format!("OfxParamType{kind}")) != Shape::None
}
