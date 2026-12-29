//! What the helper process does for the host: open one plug-in, feed it blocks, read its settings.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::abi;
use super::plug::{Module, Plug, RawParam, Setup};
use super::preset;
use crate::plugin_process::{Refusal, bytes_sound, sound_bytes};

/// Steps of a parameter that are named one by one, at most.
pub const MAX_NAMES: i32 = 256;

/// A new value of a parameter.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Set {
    pub number: u32,
    pub value: f64,
    /// `value` is in the plug-in's own unit, which only its controller can convert to 0 to 1.
    pub plain: bool,
}

#[derive(Serialize, Deserialize)]
pub enum Ask {
    /// The plug-ins in a file.
    Classes {
        path: PathBuf,
    },
    /// Open a class for sound. The data is its saved settings, or nothing.
    Open {
        path: PathBuf,
        class: String,
        sample_rate: u32,
        channels: usize,
        block: usize,
        offline: bool,
        sets: Vec<Set>,
    },
    /// Everything the open plug-in says about itself. The data of the reply is its settings.
    Describe,
    /// The settings of the open plug-in, as data.
    State,
    /// Run a block; its sound is the data, and the new sound the data of the reply. A change counts
    /// from the sample that is given with it.
    Render {
        samples: usize,
        sets: Vec<(usize, Set)>,
    },
    Close,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Class {
    pub id: String,
    pub name: String,
    pub maker: String,
    pub version: String,
    /// Such as `Fx|Delay`.
    pub kinds: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Opened {
    pub latency: usize,
    /// Seconds; negative for no end.
    pub tail: f64,
}

/// A parameter as the plug-in describes it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Said {
    pub number: u32,
    pub title: String,
    pub units: String,
    pub group: Option<String>,
    pub steps: i32,
    pub automatable: bool,
    pub list: bool,
    pub programs: bool,
    /// From 0 to 1.
    pub value: f64,
    /// The value in the plug-in's own unit now, at 0 and at 1.
    pub plain: [f64; 3],
    /// The names of the steps, or how it writes the values at [`marks`].
    pub words: Vec<String>,
}

/// Where a parameter without steps is looked at: closer together at both ends, where decibels and
/// times are steepest.
pub fn marks() -> Vec<f64> {
    let ends = [1024.0, 512.0, 256.0, 128.0].map(|n| 1.0 / n);
    let mut m: Vec<f64> = (0..=64).map(|i| f64::from(i) / 64.0).chain(ends).chain(ends.map(|x| 1.0 - x)).collect();
    m.sort_by(f64::total_cmp);
    m
}

/// How the channels of the mix go through the plug-in.
enum Layout {
    /// Channels of the main input and output of the one plug-in.
    One(usize, usize),
    /// One plug-in for each channel.
    Each,
}

struct Rig {
    plugs: Vec<Plug>,
    layout: Layout,
    channels: usize,
    sound: Vec<Vec<f32>>,
    latency: usize,
}

impl Rig {
    fn open(module: &Module, class: &abi::Tuid, setup: Setup, state: &[u8], sets: &[Set]) -> Result<Self, Refusal> {
        let one = |channels: usize| -> Result<(Plug, (usize, usize)), Refusal> {
            let mut p = Plug::open(module, class, Setup { channels, ..setup })?;
            if !state.is_empty() {
                let s = preset::read(state).filter(|s| s.class == *class);
                let s = s.ok_or_else(|| Refusal::Unsupported("these are the settings of another plug-in".into()))?;
                p.set_state(&s.component, &s.controller)?;
            }
            let main = p.start()?;
            for s in sets {
                give(&mut p, *s);
            }
            p.settle()?;
            Ok((p, main))
        };
        let n = setup.channels;
        let (first, main) = one(n)?;
        let (plugs, layout) = match main {
            (i, o) if i == n && o == n => (vec![first], Layout::One(i, o)),
            (1, 1) => {
                let rest = (1..n).map(|_| one(1).map(|p| p.0)).collect::<Result<Vec<_>, _>>()?;
                (std::iter::once(first).chain(rest).collect(), Layout::Each)
            }
            (i, o) if n <= 2 && i <= 2 && o <= 2 => (vec![first], Layout::One(i, o)),
            _ => return Err(Refusal::Unsupported(format!("it does not take {n} channels"))),
        };
        let latency = plugs.iter().map(Plug::latency).max().unwrap_or(0);
        Ok(Self { plugs, layout, channels: n, sound: vec![vec![0.0; setup.block]; n], latency })
    }

    fn opened(&self) -> Opened {
        let tail = self.plugs.iter().map(Plug::tail).fold(0.0, f64::max);
        Opened { latency: self.latency, tail: if tail.is_finite() { tail } else { -1.0 } }
    }

    fn render(&mut self, samples: usize, sets: &[(usize, Set)], data: &[u8], out: &mut Vec<u8>) -> Result<usize, Refusal> {
        self.sound.iter_mut().for_each(|c| c.resize(samples, 0.0));
        if !bytes_sound(data, &mut self.sound) {
            return Err(Refusal::Failed("the sound did not reach it whole".into()));
        }
        let (mut from, mut next) = (0, 0);
        while from < samples {
            while let Some((_, s)) = sets.get(next).filter(|s| s.0 <= from) {
                self.plugs.iter_mut().for_each(|p| give(p, *s));
                next += 1;
            }
            // up to the next change
            let to = sets.get(next).map_or(samples, |s| s.0.min(samples));
            self.part(from, to)?;
            from = to;
        }
        if !sets.is_empty() || self.plugs.iter().any(Plug::latency_changed) {
            self.latency = self.plugs.iter().map(Plug::latency).max().unwrap_or(0);
        }
        sound_bytes(&self.sound, out);
        Ok(self.latency)
    }

    fn part(&mut self, from: usize, to: usize) -> Result<(), Refusal> {
        let n = to - from;
        match self.layout {
            Layout::Each => {
                for (p, sound) in self.plugs.iter_mut().zip(&mut self.sound) {
                    if let Some(x) = p.input(0) {
                        x[..n].copy_from_slice(&sound[from..to]);
                    }
                    p.process(n)?;
                    if let Some(y) = p.output(0) {
                        sound[from..to].copy_from_slice(&y[..n]);
                    }
                }
            }
            Layout::One(inputs, outputs) => {
                let Some(p) = self.plugs.first_mut() else { return Ok(()) };
                for c in 0..inputs {
                    let Some(x) = p.input(c) else { continue };
                    if inputs < self.channels {
                        mix(self.sound.iter().map(|s| &s[from..to]), &mut x[..n]);
                    } else {
                        x[..n].copy_from_slice(&self.sound[c.min(self.channels - 1)][from..to]);
                    }
                }
                p.process(n)?;
                for (c, s) in self.sound.iter_mut().enumerate() {
                    if outputs > self.channels {
                        mix((0..outputs).filter_map(|o| Some(&p.output(o)?[..n])), &mut s[from..to]);
                    } else if let Some(y) = p.output(c.min(outputs - 1)) {
                        s[from..to].copy_from_slice(&y[..n]);
                    }
                }
            }
        }
        Ok(())
    }
}

/// The average of `from`.
fn mix<'a>(from: impl Iterator<Item = &'a [f32]>, to: &mut [f32]) {
    to.fill(0.0);
    let mut n = 0.0f32;
    for c in from {
        n += 1.0;
        to.iter_mut().zip(c).for_each(|(a, b)| *a += b);
    }
    to.iter_mut().for_each(|a| *a /= n.max(1.0));
}

/// Give `p` a value, unless it has it already: its own may be finer than what a project keeps.
fn give(p: &mut Plug, s: Set) {
    let value = if s.plain { p.to_normalized(s.number, s.value) } else { s.value };
    if value.is_finite() && (p.value(s.number) - value).abs() > 1e-6 {
        p.set(s.number, value.clamp(0.0, 1.0));
    }
}

#[derive(Default)]
pub struct Service {
    // closed before its file is
    rig: Option<Rig>,
    module: Option<(PathBuf, Module)>,
    class: Option<abi::Tuid>,
}

fn json(v: Result<impl Serialize, Refusal>) -> serde_json::Result<Value> {
    serde_json::to_value(v)
}

impl Service {
    pub fn answer(&mut self, ask: Ask, data: &[u8], out: &mut Vec<u8>) -> serde_json::Result<Value> {
        match ask {
            Ask::Classes { path } => json(self.classes(path)),
            Ask::Open { path, class, sample_rate, channels, block, offline, sets } => {
                let setup = Setup { sample_rate: f64::from(sample_rate), channels, block, offline };
                json(self.open(path, &class, setup, data, &sets))
            }
            Ask::Describe => json(self.describe(out)),
            Ask::State => json(self.state(out)),
            Ask::Render { samples, sets } => json(self.rig().and_then(|r| r.render(samples, &sets, data, out))),
            Ask::Close => {
                self.rig = None;
                json(Ok(()))
            }
        }
    }

    fn rig(&mut self) -> Result<&mut Rig, Refusal> {
        self.rig.as_mut().ok_or_else(|| Refusal::Failed("it is not open".into()))
    }

    fn module(&mut self, path: PathBuf) -> Result<&Module, Refusal> {
        if self.module.as_ref().is_none_or(|m| m.0 != path) {
            self.rig = None;
            self.module = None;
            let m = Module::load(&path)?;
            return Ok(&self.module.insert((path, m)).1);
        }
        self.module.as_ref().map(|m| &m.1).ok_or(Refusal::Missing)
    }

    fn classes(&mut self, path: PathBuf) -> Result<Vec<Class>, Refusal> {
        let classes = self.module(path)?.classes();
        let effect = |c: &super::plug::Class| c.category == "Audio Module Class" && is_effect(&c.kinds);
        Ok(classes
            .into_iter()
            .filter(effect)
            .map(|c| Class { id: super::id_text(&c.id), name: c.name, maker: c.maker, version: c.version, kinds: c.kinds })
            .collect())
    }

    fn open(&mut self, path: PathBuf, class: &str, setup: Setup, state: &[u8], sets: &[Set]) -> Result<Opened, Refusal> {
        self.rig = None;
        let id = super::id_from_text(class).ok_or(Refusal::Missing)?;
        let rig = Rig::open(self.module(path)?, &id, setup, state, sets)?;
        let opened = rig.opened();
        self.rig = Some(rig);
        self.class = Some(id);
        Ok(opened)
    }

    fn state(&mut self, out: &mut Vec<u8>) -> Result<(), Refusal> {
        let class = self.class.ok_or(Refusal::Missing)?;
        let (component, controller) = self.rig()?.plugs.first().ok_or(Refusal::Missing)?.state()?;
        *out = preset::write(&preset::Preset { class, component, controller });
        Ok(())
    }

    fn describe(&mut self, out: &mut Vec<u8>) -> Result<Vec<Said>, Refusal> {
        self.state(out)?;
        let p = self.rig()?.plugs.first().ok_or(Refusal::Missing)?;
        let shown = |r: &RawParam| r.flags & (abi::READ_ONLY | abi::HIDDEN) == 0;
        Ok(p.params().into_iter().filter(shown).map(|r| say(p, r)).collect())
    }
}

fn say(p: &Plug, r: RawParam) -> Said {
    let value = p.value(r.number);
    let plain = [value, 0.0, 1.0].map(|v| p.to_plain(r.number, v));
    // the words are only needed where the plug-in's own unit says nothing
    let words = match r.steps {
        n @ 1..=MAX_NAMES => (0..=n).map(|i| p.words(r.number, f64::from(i) / f64::from(n))).collect(),
        0 if plain[1] == 0.0 && plain[2] == 1.0 => marks().into_iter().map(|v| p.words(r.number, v)).collect(),
        _ => Vec::new(),
    };
    Said {
        number: r.number,
        title: r.title,
        units: r.units,
        group: r.group,
        steps: r.steps,
        automatable: r.flags & abi::CAN_AUTOMATE != 0,
        list: r.flags & abi::LIST != 0,
        programs: r.flags & abi::PROGRAM_CHANGE != 0,
        value,
        plain: plain.map(|v| if v.is_finite() { v } else { 0.0 }),
        words,
    }
}

/// Whether a class with these kinds is an effect that works on its own on a clip.
fn is_effect(kinds: &str) -> bool {
    let has = |k: &str| kinds.split('|').any(|x| x.trim().eq_ignore_ascii_case(k));
    // a file that does not say is asked when it is opened: without a sound input it is refused then
    !has("OnlyARA") && (has("Fx") || !has("Instrument"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instruments_are_not_effects_unless_they_say_both() {
        for (kinds, effect) in [("Fx|Delay", true), ("Instrument|Synth", false), ("Fx|Instrument", true), ("", true), ("Fx|OnlyARA", false)] {
            assert_eq!(is_effect(kinds), effect, "{kinds}");
        }
    }

    #[test]
    fn the_marks_go_from_end_to_end_in_order() {
        let m = marks();
        assert!(m.windows(2).all(|w| w[0] < w[1]), "{m:?}");
        assert_eq!((m[0], m[m.len() - 1]), (0.0, 1.0));
    }
}
