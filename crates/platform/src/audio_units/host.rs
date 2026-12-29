//! What the mixer sees of the Audio Units on this Mac.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use objc2_audio_toolbox::AudioUnitParameterUnit as Measure;

use filmcraft_project::effect::plugin::{AudioUnitId, PluginState};
use filmcraft_render::audio_fx::plugins::{
    self, Mode, PluginConfig, PluginDescription, PluginError, PluginHost, PluginInfo, PluginInstance, PluginParam, PluginParamKind,
};

use super::unit::{self, Component, RawParam, Unit};
use super::worker::{Order, Param, Worker, within};

/// The most parameters an effect shows. Some plug-ins publish thousands (one per step of a
/// sequencer); those past this keep the values in the plug-in's saved settings.
const MAX_PARAMS: usize = 512;
/// The most values that are shown as a list of names.
const MAX_CHOICES: f32 = 256.0;
/// Longest to wait for a plug-in that is opened to be described.
const DESCRIBE_LIMIT: Duration = Duration::from_secs(20);
/// Sample rate, channels and block a plug-in is described with.
const DESCRIBE_FORMAT: (u32, usize, usize) = (48_000, 2, 512);

/// Not offered: Apple's AUNetSend publishes its sound on the network, which this program never does.
pub(super) const LEFT_OUT: &[&str] = &["au:aufx:nsnd:appl"];

/// The Audio Units on this Mac.
#[derive(Default)]
pub struct AudioUnits {
    list: Mutex<Option<Vec<PluginInfo>>>,
    /// The parameters of the plug-ins that were opened, by effect id.
    params: Mutex<HashMap<String, Arc<Vec<Param>>>>,
}

/// Make the Audio Units on this Mac available as effects (once, when the program starts).
pub fn register() {
    plugins::set_host(Some(Arc::new(AudioUnits::default())));
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// macOS packs a version as major, minor and patch in 16, 8 and 8 bits.
fn version(v: u32) -> String {
    format!("{}.{}.{}", v >> 16, (v >> 8) & 0xff, v & 0xff)
}

fn info(c: &Component) -> PluginInfo {
    let (maker, name) = c.name.split_once(':').map_or(("", c.name.as_str()), |(m, n)| (m.trim(), n.trim()));
    let id = c.id.effect_id();
    PluginInfo { name: if name.is_empty() { id.clone() } else { name.to_owned() }, id, maker: maker.to_owned(), version: version(c.version) }
}

fn installed() -> Vec<PluginInfo> {
    let mut list: Vec<PluginInfo> = unit::components().iter().map(info).filter(|i| !LEFT_OUT.contains(&i.id.as_str())).collect();
    list.sort_by_cached_key(|i| (i.maker.to_lowercase(), i.name.to_lowercase(), i.id.clone()));
    list.dedup_by(|a, b| a.id == b.id);
    list
}

fn unit_label(p: &RawParam) -> String {
    match Measure(p.unit) {
        Measure::Percent => "%",
        // Apple's own effects count a mix from 0 to 100
        Measure::EqualPowerCrossfade if p.max == 100.0 => "%",
        Measure::Seconds => "s",
        Measure::SampleFrames => "samples",
        Measure::Phase | Measure::Degrees => "°",
        Measure::Hertz => "Hz",
        Measure::Cents | Measure::AbsoluteCents => "cents",
        Measure::RelativeSemiTones => "semitones",
        Measure::Decibels => "dB",
        Measure::Meters => "m",
        Measure::Octaves => "oct",
        Measure::BPM => "BPM",
        Measure::Beats => "beats",
        Measure::Milliseconds => "ms",
        Measure::Ratio => ":1",
        Measure::CustomUnit => return p.custom_unit.as_deref().unwrap_or_default().trim().to_owned(),
        _ => "",
    }
    .to_owned()
}

/// A parameter as the project shows it, and as the plug-in takes it.
pub(super) fn param(p: &RawParam) -> (PluginParam, Param) {
    let id = format!("p{}", p.number);
    let steps = p.max - p.min;
    let now = p.value.max(p.min).min(p.max);
    let whole = p.min.fract() == 0.0 && p.max.fract() == 0.0;
    let measure = Measure(p.unit);
    let is_switch = measure == Measure::Boolean || (measure == Measure::Indexed && whole && steps == 1.0 && p.names.is_empty());
    let is_choice = !is_switch && whole && steps < MAX_CHOICES && (measure == Measure::Indexed || p.names.len() as f32 == steps + 1.0);
    let (kind, value, base) = if is_switch {
        (PluginParamKind::Switch, if now > p.min { 1.0 } else { 0.0 }, p.min)
    } else if is_choice {
        // names that are missing are shown as the number
        let name = |i: usize| p.names.get(i).filter(|n| !n.trim().is_empty()).cloned().unwrap_or_else(|| format!("{}", p.min + i as f32));
        (PluginParamKind::Choice((0..=steps as usize).map(name).collect()), (now - p.min).round(), p.min)
    } else {
        let decimals = if measure == Measure::Hertz || steps >= 1000.0 {
            0
        } else if steps >= 50.0 {
            1
        } else if steps > 2.0 {
            2
        } else {
            3
        };
        (PluginParamKind::Number { min: p.min.into(), max: p.max.into(), unit: unit_label(p), decimals }, now, 0.0)
    };
    let label = if p.name.is_empty() { format!("Parameter {}", p.number) } else { p.name.clone() };
    (
        PluginParam { id: id.clone(), label, group: p.group.clone(), kind, value: value.into(), animatable: p.live },
        Param { id, number: p.number, base, min: p.min, max: p.max, hertz: measure == Measure::Hertz },
    )
}

/// Open a unit as [`Worker`] would, to look at it.
fn open(id: AudioUnitId, state: &[u8]) -> Result<Unit, PluginError> {
    let (rate, channels, block) = DESCRIBE_FORMAT;
    let one = |channels: usize| -> Result<Unit, PluginError> {
        let mut u = Unit::open(id, DESCRIBE_LIMIT)?;
        u.configure(rate, channels, block, false)?;
        if !state.is_empty() {
            u.set_state(state)?;
        }
        u.start()?;
        Ok(u)
    };
    match one(channels) {
        // the error for stereo is the one to report: it is what a clip would run into
        Err(e @ (PluginError::Unsupported(_) | PluginError::Failed(_))) => one(1).map_err(|_| e),
        r => r,
    }
}

fn parse(id: &str) -> Result<AudioUnitId, PluginError> {
    AudioUnitId::parse(id).filter(|_| !LEFT_OUT.contains(&id)).ok_or(PluginError::Missing)
}

impl AudioUnits {
    /// Open the plug-in with `state`, do `change` to it, and describe the result.
    fn describe_after(
        &self,
        id: &str,
        state: Vec<u8>,
        change: impl FnOnce(&mut Unit) -> Result<(), PluginError> + Send + 'static,
    ) -> Result<PluginDescription, PluginError> {
        let unit = parse(id)?;
        let info = self.list().into_iter().find(|i| i.id == id).ok_or(PluginError::Missing)?;
        let (description, table) = within(DESCRIBE_LIMIT, move || {
            let mut u = open(unit, &state)?;
            change(&mut u)?;
            let raw = u.params();
            let (params, mut table): (Vec<PluginParam>, Vec<Param>) = raw.iter().take(MAX_PARAMS).map(param).unzip();
            table.sort_by(|a, b| a.id.cmp(&b.id));
            let d = PluginDescription {
                info,
                params,
                hidden_params: raw.len().saturating_sub(MAX_PARAMS),
                state: u.state()?,
                presets: u.presets().into_iter().map(|p| p.1).collect(),
                latency_seconds: u.latency(),
                tail_seconds: u.tail(),
                separate_process: u.separate_process,
            };
            Ok((d, table))
        })?;
        lock(&self.params).insert(id.to_owned(), Arc::new(table));
        Ok(description)
    }

    fn table(&self, id: &str) -> Result<Arc<Vec<Param>>, PluginError> {
        if let Some(t) = lock(&self.params).get(id).cloned() {
            return Ok(t);
        }
        self.describe(id, None)?;
        lock(&self.params).get(id).cloned().ok_or(PluginError::Missing)
    }
}

impl PluginHost for AudioUnits {
    fn list(&self) -> Vec<PluginInfo> {
        lock(&self.list).get_or_insert_with(installed).clone()
    }

    fn rescan(&self) -> Vec<PluginInfo> {
        let list = installed();
        lock(&self.params).clear();
        *lock(&self.list) = Some(list.clone());
        list
    }

    fn describe(&self, id: &str, state: Option<&PluginState>) -> Result<PluginDescription, PluginError> {
        self.describe_after(id, state.map(|s| s.bytes().to_vec()).unwrap_or_default(), |_| Ok(()))
    }

    fn describe_preset(&self, id: &str, preset: usize) -> Result<PluginDescription, PluginError> {
        self.describe_after(id, Vec::new(), move |u| {
            let (number, _) = u.presets().into_iter().nth(preset).ok_or_else(|| PluginError::Unsupported("it has no such preset".into()))?;
            u.use_preset(number)
        })
    }

    fn save_state(&self, id: &str, state: &PluginState, params: &[(String, f32)]) -> Result<Vec<u8>, PluginError> {
        let (unit, table) = (parse(id)?, self.table(id)?);
        let (state, params) = (state.bytes().to_vec(), params.to_vec());
        within(DESCRIBE_LIMIT, move || {
            let mut u = open(unit, &state)?;
            for (id, v) in params {
                if let Ok(i) = table.binary_search_by(|p| p.id.as_str().cmp(&id)) {
                    table[i].give(&mut u, v)?;
                }
            }
            u.state()
        })
    }

    fn create(&self, c: &PluginConfig) -> Result<Box<dyn PluginInstance>, PluginError> {
        let unit = parse(c.id)?;
        // scrubbing asks from the sound device's callback: a plug-in nobody has opened yet is not heard there
        let known = lock(&self.params).get(c.id).cloned();
        let params = match known {
            Some(p) => p,
            None if c.mode == Mode::Scrub => return Err(PluginError::TimedOut),
            None => self.table(c.id)?,
        };
        let values = c.params.iter().filter_map(|(id, v)| params.binary_search_by(|p| p.id.as_str().cmp(id)).ok().map(|i| (i, *v))).collect();
        Ok(Box::new(Worker::open(Order {
            unit,
            sample_rate: c.sample_rate,
            channels: c.channels,
            block: c.block,
            offline: c.mode == Mode::Offline,
            state: c.state.bytes().to_vec(),
            params,
            values,
            wait: c.wait,
        })?))
    }
}
