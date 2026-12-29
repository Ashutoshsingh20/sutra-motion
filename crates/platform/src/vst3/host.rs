//! What the mixer sees of the VST3 plug-ins on this Mac.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use filmcraft_project::effect::plugin::{self, PluginState};
use filmcraft_render::audio_fx::plugins::{
    Mode, ParamEvent, PluginConfig, PluginDescription, PluginError, PluginHost, PluginInfo, PluginInstance, PluginParam, PluginParamKind,
};

use super::preset;
use super::scan::folders;
use super::service::{Ask, Class, MAX_NAMES, Opened, Said, Set, marks};
use crate::plugin_process::{self as process, Fault, Helper, bytes_sound, sound_bytes};
use crate::plugin_shelf::{Found, Listed, Shelf};

/// The most parameters an effect shows; the others keep the values in the plug-in's saved settings.
const MAX_PARAMS: usize = 512;
/// Longest to wait for a plug-in that is opened to be described.
const DESCRIBE_LIMIT: Duration = Duration::from_secs(30);
/// Longest to wait for the first search to come across a plug-in that is needed now.
const SEARCH_LIMIT: Duration = Duration::from_secs(60);
/// How long the list may keep its caller waiting. After that it grows while the search goes on.
const LIST_WAIT: Duration = Duration::from_millis(150);
const RESCAN_WAIT: Duration = Duration::from_secs(10);
/// Sample rate, channels and block a plug-in is described with.
const DESCRIBE_FORMAT: (u32, usize, usize) = (48_000, 2, 512);
const MAX_PRESETS: usize = 2_000;

/// How a project's number becomes the plug-in's value from 0 to 1.
#[derive(Clone, Debug, PartialEq)]
enum Scale {
    /// The plug-in converts from its own unit.
    Plain,
    /// This many steps, from the first number to the last.
    Steps(i32, f64, f64),
    /// 0 to 100 %, for a plug-in that does not say more.
    Percent,
    /// The number the plug-in writes, and the value where it writes it. Rising in both.
    Written(Vec<(f64, f64)>),
}

/// A parameter as the project knows it.
#[derive(Clone, Debug, PartialEq)]
struct Param {
    /// `p` and the number.
    id: String,
    number: u32,
    scale: Scale,
}

fn along(x: f64, a: (f64, f64), b: (f64, f64)) -> f64 {
    if b.0 > a.0 { a.1 + (x - a.0) / (b.0 - a.0) * (b.1 - a.1) } else { a.1 }
}

/// `x` on the line through `points`, which rise in their first number.
fn look_up(points: impl Iterator<Item = (f64, f64)> + Clone, x: f64) -> f64 {
    let next = points.clone().skip(1);
    let last = points.clone().last().map_or(0.0, |p| p.1);
    let first = points.clone().next().unwrap_or_default();
    if x <= first.0 {
        return first.1;
    }
    points.zip(next).find(|(_, b)| x <= b.0).map_or(last, |(a, b)| along(x, a, b))
}

impl Param {
    fn set(&self, project: f32) -> Set {
        let v = f64::from(project);
        let value = match &self.scale {
            Scale::Plain => return Set { number: self.number, value: v, plain: true },
            Scale::Steps(steps, min, max) => {
                let n = f64::from((*steps).max(1));
                ((v - min) / (max - min) * n).round().clamp(0.0, n) / n
            }
            Scale::Percent => (v / 100.0).clamp(0.0, 1.0),
            Scale::Written(points) => look_up(points.iter().copied(), v),
        };
        Set { number: self.number, value, plain: false }
    }
}

/// A number and its unit as a plug-in writes them: `-12.0 dB`, `1.2 kHz`, `-oo`.
fn read_words(text: &str) -> Option<(f64, String)> {
    let t = text.trim().replace(['\u{2212}', '\u{2013}'], "-");
    let end = t.char_indices().find(|(i, c)| !(c.is_ascii_digit() || *c == '.' || (*i == 0 && matches!(c, '-' | '+')))).map_or(t.len(), |(i, _)| i);
    let (number, unit) = t.split_at(end);
    let unit = unit.trim();
    if matches!(number, "-" | "") && ["oo", "inf", "-inf", "∞", "-∞"].iter().any(|w| unit.to_lowercase().starts_with(w)) && t.starts_with('-') {
        return Some((f64::NEG_INFINITY, String::new()));
    }
    let v: f64 = number.trim_start_matches('+').parse().ok()?;
    Some(match unit {
        "kHz" | "KHz" | "khz" => (v * 1000.0, "Hz".into()),
        "k" | "K" => (v * 1000.0, String::new()),
        "s" | "sec" => (v * 1000.0, "ms".into()),
        u => (v, u.to_owned()),
    })
}

/// The scale of a parameter whose plug-in only tells its values in words, with the unit: the
/// numbers have to rise from end to end, all in one unit.
fn written(words: &[String]) -> Option<(Vec<(f64, f64)>, String)> {
    let read: Vec<(f64, String)> = words.iter().map(|w| read_words(w)).collect::<Option<_>>()?;
    let mut unit = String::new();
    for u in read.iter().map(|r| &r.1).filter(|u| !u.is_empty()) {
        if unit.is_empty() {
            unit.clone_from(u);
        } else if unit != *u {
            return None;
        }
    }
    let mut points: Vec<(f64, f64)> = Vec::new();
    for (value, at) in read.iter().map(|r| r.0).zip(marks()) {
        match points.last() {
            Some(last) if value < last.0 => return None,
            // rounded to the same number: the first of them stands for it
            Some(last) if value == last.0 => {}
            _ => points.push((value, at)),
        }
    }
    // silence at the lower end gets a number below the first one that has any
    if let [(first, _), (second, _), ..] = points.as_mut_slice()
        && *first == f64::NEG_INFINITY
    {
        *first = (*second - 24.0).min(-96.0);
    }
    if let Some(end) = points.last_mut() {
        end.1 = 1.0;
    }
    (points.len() >= 8 && points.iter().all(|p| p.0.is_finite())).then_some((points, unit))
}

fn decimals(range: f64, unit: &str) -> u8 {
    match range {
        r if unit == "Hz" || r >= 1000.0 => 0,
        r if r >= 50.0 => 1,
        r if r > 2.0 => 2,
        _ => 3,
    }
}

/// `v` without the last digits that converting it there and back leaves behind: 0 dB and not
/// 0.0000000000000027 dB. `range` is what counts as a lot here.
fn neat(v: f64, range: f64) -> f64 {
    let short = (v * 1e6).round() / 1e6;
    if (short - v).abs() <= range.abs() * 1e-9 { short } else { v }
}

/// A parameter as the project shows it, and as the plug-in takes it.
fn param(s: &Said) -> (PluginParam, Param) {
    let id = format!("p{}", s.number);
    let [now, min, max] = s.plain;
    let number = |min: f64, max: f64, unit: &str, decimals| PluginParamKind::Number { min, max, unit: unit.to_owned(), decimals };
    let numeric = !s.words.is_empty() && s.words.iter().all(|w| read_words(w).is_some());
    let (kind, value, scale) = if s.steps == 1 && !s.list && !s.programs && (numeric || on_off(&s.words)) {
        (PluginParamKind::Switch, s.value.round(), Scale::Steps(1, 0.0, 1.0))
    } else if (1..=MAX_NAMES).contains(&s.steps) && (s.list || s.programs || !numeric) {
        let n = f64::from(s.steps);
        let names = (0..=s.steps as usize).map(|i| s.words.get(i).filter(|w| !w.is_empty()).cloned().unwrap_or_else(|| format!("{}", i + 1)));
        (PluginParamKind::Choice(names.collect()), (s.value * n).round(), Scale::Steps(s.steps, 0.0, n))
    } else if s.steps > 0 && min < max {
        (number(min, max, &s.units, 0), now, Scale::Steps(s.steps, min, max))
    } else if min < max && (min, max) != (0.0, 1.0) {
        (number(min, max, &s.units, decimals(max - min, &s.units)), neat(now, max - min), Scale::Plain)
    } else if let Some((points, unit)) = written(&s.words) {
        let (low, high) = (points[0].0, points[points.len() - 1].0);
        let unit = if unit.is_empty() && !(low, high).eq(&(0.0, 1.0)) { s.units.clone() } else { unit };
        let value = look_up(points.iter().map(|p| (p.1, p.0)), s.value);
        (number(low, high, &unit, decimals(high - low, &unit)), value, Scale::Written(points))
    } else {
        (number(0.0, 100.0, "%", 1), s.value * 100.0, Scale::Percent)
    };
    let label = if s.title.is_empty() { format!("Parameter {}", s.number) } else { s.title.clone() };
    (PluginParam { id: id.clone(), label, group: s.group.clone(), kind, value, animatable: s.automatable }, Param { id, number: s.number, scale })
}

fn on_off(words: &[String]) -> bool {
    let is = |i: usize, list: &[&str]| words.get(i).is_some_and(|w| w.is_empty() || list.iter().any(|l| l.eq_ignore_ascii_case(w)));
    is(0, &["off", "no", "false", "disabled", "inactive"]) && is(1, &["on", "yes", "true", "enabled", "active"])
}

/// A preset a plug-in comes with.
#[derive(Clone, Debug, PartialEq)]
enum Preset {
    /// The parameter that picks a program, and its value for this one.
    Program(u32, f64),
    File(PathBuf),
}

/// What is known about a plug-in that was opened.
struct Table {
    /// Sorted by id.
    params: Vec<Param>,
    presets: Vec<Preset>,
}

/// The VST3 plug-ins on this Mac.
pub struct Vst3 {
    shelf: Shelf<Class>,
    tables: Mutex<HashMap<String, Arc<Table>>>,
    /// The folders with the preset files plug-in makers install.
    presets: Vec<PathBuf>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Default for Vst3 {
    fn default() -> Self {
        let home = std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Library/Audio/Presets"));
        let kept = filmcraft_engine::autosave::default_data_dir().map(|d| d.join("VST3 Plug-ins.json"));
        Self::new(folders(), kept, home.into_iter().chain(["/Library/Audio/Presets".into()]).collect())
    }
}

/// The key of a plug-in file among the idle helpers.
fn key(f: &Found<Class>) -> String {
    format!("vst3:{}", f.path.display())
}

impl Listed for Class {
    const SUFFIX: &'static str = ".vst3";
    const WHAT: &'static str = "VST3";

    fn id(&self) -> String {
        format!("{}{}", plugin::VST3_PREFIX, self.id)
    }
    fn order(&self) -> (String, String) {
        (self.maker.to_lowercase(), self.name.to_lowercase())
    }
    fn read(path: &std::path::Path) -> Result<(Vec<Self>, Option<String>), String> {
        let ask = process::Ask::Vst3(Ask::Classes { path: path.to_owned() });
        let c = Helper::start().and_then(|mut h| h.ask(&ask, &[], &mut Vec::new(), DESCRIBE_LIMIT)).map_err(Fault::sentence)?;
        Ok((c, None))
    }
}

fn info(c: &Class) -> PluginInfo {
    let name = if c.name.is_empty() { Listed::id(c) } else { c.name.clone() };
    PluginInfo { id: Listed::id(c), name, maker: c.maker.clone(), version: c.version.clone() }
}

/// How [`Vst3::open`] opens a plug-in.
struct Order<'a> {
    format: (u32, usize, usize),
    offline: bool,
    state: &'a [u8],
    sets: Vec<Set>,
    wait: Duration,
}

impl Vst3 {
    /// `kept`: a file to remember the plug-ins in. `presets`: folders with preset files, by maker.
    pub fn new(folders: Vec<PathBuf>, kept: Option<PathBuf>, presets: Vec<PathBuf>) -> Self {
        Self { shelf: Shelf::new(folders, kept), tables: Mutex::default(), presets }
    }

    fn find(&self, id: &str) -> Result<Found<Class>, PluginError> {
        self.shelf.look(false);
        self.shelf.find(id, SEARCH_LIMIT).ok_or(PluginError::Missing)
    }

    fn open(f: &Found<Class>, o: &Order) -> Result<(Helper, Opened), PluginError> {
        let started = Instant::now();
        let lent = process::lend(&key(f));
        let used_before = lent.is_some();
        let mut h = lent.map_or_else(Helper::start, Ok)?;
        let (sample_rate, channels, block) = o.format;
        let ask = Ask::Open { path: f.path.clone(), class: f.item.id.clone(), sample_rate, channels, block, offline: o.offline, sets: o.sets.clone() };
        let left = o.wait.saturating_sub(started.elapsed()).max(Duration::from_millis(1));
        match h.ask(&process::Ask::Vst3(ask), &[o.state], &mut Vec::new(), left) {
            Ok(opened) => Ok((h, opened)),
            // it went down while the one before was closed, which says nothing about this one
            Err(Fault::Crashed) if used_before => Self::open(f, o),
            Err(e) => {
                // a plug-in that says no leaves its helper as good as before
                if matches!(e, Fault::Refused(_)) {
                    process::give_back(&key(f), h);
                }
                Err(e.into())
            }
        }
    }

    fn close(f: &Found<Class>, mut h: Helper) {
        h.tell(&process::Ask::Vst3(Ask::Close));
        process::give_back(&key(f), h);
    }

    /// Open the plug-in with `state` and then `sets`, and describe the result.
    fn describe_after(&self, id: &str, state: &[u8], sets: Vec<Set>) -> Result<PluginDescription, PluginError> {
        let f = self.find(id)?;
        let (mut h, opened) = Self::open(&f, &Order { format: DESCRIBE_FORMAT, offline: false, state, sets, wait: DESCRIBE_LIMIT })?;
        let mut saved = Vec::new();
        let said: Vec<Said> = h.ask(&process::Ask::Vst3(Ask::Describe), &[], &mut saved, DESCRIBE_LIMIT)?;
        Self::close(&f, h);
        let (params, mut table): (Vec<PluginParam>, Vec<Param>) = said.iter().take(MAX_PARAMS).map(param).unzip();
        table.sort_by(|a, b| a.id.cmp(&b.id));
        let (names, presets) = self.presets(&f, &said);
        lock(&self.tables).insert(id.to_owned(), Arc::new(Table { params: table, presets }));
        Ok(PluginDescription {
            info: info(&f.item),
            params,
            hidden_params: said.len().saturating_sub(MAX_PARAMS),
            state: saved,
            presets: names,
            latency_seconds: opened.latency as f64 / f64::from(DESCRIBE_FORMAT.0),
            tail_seconds: tail(opened),
            separate_process: true,
        })
    }

    /// The programs in the plug-in, and then the preset files that were installed with it.
    fn presets(&self, f: &Found<Class>, said: &[Said]) -> (Vec<String>, Vec<Preset>) {
        let mut list: Vec<(String, Preset)> = Vec::new();
        if let Some(p) = said.iter().find(|s| s.programs && s.steps > 0) {
            let at = |i: usize| i as f64 / f64::from(p.steps);
            list.extend(p.words.iter().enumerate().filter(|(_, w)| !w.is_empty()).map(|(i, w)| (w.clone(), Preset::Program(p.number, at(i)))));
        }
        let mut files = Vec::new();
        for root in &self.presets {
            preset_files(&root.join(plain(&f.item.maker)).join(plain(&f.item.name)), 3, &mut files);
        }
        list.extend(files.into_iter().map(|p| (p.file_stem().unwrap_or_default().to_string_lossy().into_owned(), Preset::File(p))));
        list.truncate(MAX_PRESETS);
        list.into_iter().unzip()
    }

    fn table(&self, id: &str) -> Result<Arc<Table>, PluginError> {
        if let Some(t) = lock(&self.tables).get(id).cloned() {
            return Ok(t);
        }
        self.describe(id, None)?;
        lock(&self.tables).get(id).cloned().ok_or(PluginError::Missing)
    }

    /// Have a helper ready for a plug-in that is needed while there is no time to start one.
    fn warm_up(f: Found<Class>) {
        static BUSY: Mutex<Vec<String>> = Mutex::new(Vec::new());
        let key = key(&f);
        {
            let mut g = lock(&BUSY);
            if g.contains(&key) {
                return;
            }
            g.push(key.clone());
        }
        let work = move || {
            let ask = process::Ask::Vst3(Ask::Classes { path: f.path });
            if let Ok(mut h) = Helper::start()
                && h.ask::<Vec<super::service::Class>>(&ask, &[], &mut Vec::new(), DESCRIBE_LIMIT).is_ok()
            {
                process::give_back(&key, h);
            }
            lock(&BUSY).retain(|k| *k != key);
        };
        if let Err(e) = std::thread::Builder::new().name("vst3-warm-up".into()).spawn(work) {
            log::debug!("no helper was started ahead: {e}");
        }
    }
}

/// A name as a folder name: what the makers' installers leave out is left out.
fn plain(name: &str) -> String {
    name.replace(['/', ':'], "_")
}

fn preset_files(dir: &std::path::Path, depth: usize, found: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    for p in paths {
        if found.len() >= MAX_PRESETS {
            return;
        }
        if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("vstpreset")) {
            found.push(p);
        } else if depth > 0 && p.is_dir() {
            preset_files(&p, depth - 1, found);
        }
    }
}

fn tail(o: Opened) -> f64 {
    if o.tail < 0.0 { f64::INFINITY } else { o.tail }
}

impl PluginHost for Vst3 {
    fn list(&self) -> Vec<PluginInfo> {
        self.shelf.look(false);
        self.shelf.wait_once(LIST_WAIT);
        self.shelf.list().iter().map(|f| info(&f.item)).collect()
    }

    fn rescan(&self) -> Vec<PluginInfo> {
        self.shelf.wait(RESCAN_WAIT);
        process::dismiss_idle();
        lock(&self.tables).clear();
        self.shelf.look(true);
        self.shelf.wait(RESCAN_WAIT);
        self.shelf.list().iter().map(|f| info(&f.item)).collect()
    }

    fn searching(&self) -> bool {
        self.shelf.busy()
    }

    fn unreadable(&self) -> Vec<(String, String)> {
        self.shelf.unreadable().into_iter().map(|(p, why)| (p.display().to_string(), why)).collect()
    }

    fn describe(&self, id: &str, state: Option<&PluginState>) -> Result<PluginDescription, PluginError> {
        self.describe_after(id, state.map(PluginState::bytes).unwrap_or_default(), Vec::new())
    }

    fn describe_preset(&self, id: &str, preset: usize) -> Result<PluginDescription, PluginError> {
        let t = self.table(id)?;
        match t.presets.get(preset).ok_or_else(|| PluginError::Unsupported("it has no such preset".into()))? {
            Preset::Program(number, value) => self.describe_after(id, &[], vec![Set { number: *number, value: *value, plain: false }]),
            Preset::File(p) => {
                let bytes =
                    std::fs::metadata(p).and_then(|m| if m.len() > (64 << 20) { Err(std::io::ErrorKind::FileTooLarge.into()) } else { std::fs::read(p) });
                let bytes = bytes.map_err(|e| PluginError::Failed(format!("its preset file could not be read: {e}")))?;
                if preset::read(&bytes).is_none() {
                    return Err(PluginError::Failed("its preset file is damaged".into()));
                }
                self.describe_after(id, &bytes, Vec::new())
            }
        }
    }

    fn save_state(&self, id: &str, state: &PluginState, params: &[(String, f32)]) -> Result<Vec<u8>, PluginError> {
        let (f, t) = (self.find(id)?, self.table(id)?);
        let sets = t.sets(params);
        let (mut h, _) = Self::open(&f, &Order { format: DESCRIBE_FORMAT, offline: false, state: state.bytes(), sets, wait: DESCRIBE_LIMIT })?;
        let mut saved = Vec::new();
        h.ask::<()>(&process::Ask::Vst3(Ask::State), &[], &mut saved, DESCRIBE_LIMIT)?;
        Self::close(&f, h);
        Ok(saved)
    }

    fn create(&self, c: &PluginConfig) -> Result<Box<dyn PluginInstance>, PluginError> {
        let known = lock(&self.tables).get(c.id).cloned();
        let table = match known {
            Some(t) => t,
            // scrubbing asks from the sound device's callback: a plug-in nobody has opened yet is not heard there
            None if c.mode == Mode::Scrub => return Err(PluginError::TimedOut),
            None => self.table(c.id)?,
        };
        let f = self.find(c.id)?;
        if c.mode == Mode::Scrub && !process::has_idle(&key(&f)) {
            Self::warm_up(f);
            return Err(PluginError::TimedOut);
        }
        let sets = table.sets(c.params);
        let format = (c.sample_rate, c.channels, c.block);
        let (helper, opened) = Self::open(&f, &Order { format, offline: c.mode == Mode::Offline, state: c.state.bytes(), sets, wait: c.wait })?;
        let ids = table.params.iter().map(|p| p.id.clone()).collect();
        Ok(Box::new(Instance { helper: Some(helper), file: f, ids, table, latency: opened.latency, tail: tail(opened), bytes: Vec::new(), reply: Vec::new() }))
    }
}

impl Table {
    fn sets(&self, values: &[(String, f32)]) -> Vec<Set> {
        let find = |id: &str| self.params.binary_search_by(|p| p.id.as_str().cmp(id)).ok();
        values.iter().filter_map(|(id, v)| Some(self.params[find(id)?].set(*v))).collect()
    }
}

/// An open plug-in in its helper.
struct Instance {
    helper: Option<Helper>,
    file: Found<Class>,
    ids: Vec<String>,
    table: Arc<Table>,
    latency: usize,
    tail: f64,
    bytes: Vec<u8>,
    reply: Vec<u8>,
}

impl PluginInstance for Instance {
    fn params(&self) -> &[String] {
        &self.ids
    }
    fn latency(&self) -> usize {
        self.latency
    }
    fn tail(&self) -> f64 {
        self.tail
    }
    fn render(&mut self, input: &[Vec<f32>], events: &[ParamEvent], output: &mut [Vec<f32>], wait: Duration) -> Result<(), PluginError> {
        let helper = self.helper.as_mut().ok_or(PluginError::Crashed)?;
        sound_bytes(input, &mut self.bytes);
        let sets = events.iter().filter_map(|e| Some((e.offset, self.table.params.get(e.param)?.set(e.value)))).collect();
        let ask = process::Ask::Vst3(Ask::Render { samples: input.first().map_or(0, Vec::len), sets });
        match helper.ask(&ask, &[&self.bytes], &mut self.reply, wait) {
            Ok(latency) => self.latency = latency,
            Err(e) => {
                self.helper = None;
                return Err(e.into());
            }
        }
        if bytes_sound(&self.reply, output) { Ok(()) } else { Err(PluginError::Failed("it sent sound of another length".into())) }
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        if let Some(h) = self.helper.take() {
            Vst3::close(&self.file, h);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(steps: i32, plain: [f64; 3], value: f64, words: Vec<String>) -> Said {
        Said { number: 7, title: "T".into(), units: "u".into(), group: None, steps, automatable: true, list: false, programs: false, value, plain, words }
    }

    /// The project's number for a value goes back to that value.
    fn round_trip(s: &Said) -> (PluginParam, f64) {
        let (shown, p) = param(s);
        let back = p.set(shown.value as f32);
        (shown, back.value)
    }

    #[test]
    fn a_parameter_that_is_only_told_in_words_gets_the_numbers_the_plug_in_writes() {
        let db = |v: f64| if v <= 0.0 { "-oo dB".into() } else { format!("{:.1} dB", 20.0 * v.log10()) };
        let (shown, back) = round_trip(&said(0, [0.5, 0.0, 1.0], 0.5, marks().into_iter().map(db).collect()));
        let PluginParamKind::Number { min, max, unit, .. } = &shown.kind else { panic!("{shown:?}") };
        assert!(*min <= -84.0 && *max == 0.0 && unit == "dB", "{shown:?}");
        assert!((shown.value + 6.0).abs() < 0.1 && (back - 0.5).abs() < 1e-4, "{} {back}", shown.value);

        let hz = |v: f64| {
            let f = 20.0 * 1000f64.powf(v);
            if f >= 1000.0 { format!("{:.2} kHz", f / 1000.0) } else { format!("{f:.0} Hz") }
        };
        let (shown, back) = round_trip(&said(0, [0.25, 0.0, 1.0], 0.25, marks().into_iter().map(hz).collect()));
        let PluginParamKind::Number { min, max, unit, .. } = &shown.kind else { panic!("{shown:?}") };
        assert_eq!((*min, *max, unit.as_str()), (20.0, 20_000.0, "Hz"));
        assert!((back - 0.25).abs() < 1e-3, "{back}");
    }

    #[test]
    fn words_that_are_no_scale_leave_a_percentage() {
        let pan = |v: f64| if v < 0.5 { format!("{:.0} L", 100.0 - 200.0 * v) } else { format!("{:.0} R", 200.0 * v - 100.0) };
        for words in [marks().into_iter().map(pan).collect(), vec![String::new(); marks().len()], vec!["5".into(); marks().len()]] {
            let (shown, back) = round_trip(&said(0, [0.75, 0.0, 1.0], 0.75, words));
            assert!(matches!(&shown.kind, PluginParamKind::Number { min: 0.0, max: 100.0, unit, .. } if unit == "%"), "{shown:?}");
            assert_eq!((shown.value, back), (75.0, 0.75));
        }
    }

    #[test]
    fn a_value_is_not_left_with_the_dirt_of_its_conversion() {
        let (shown, _) = round_trip(&said(0, [2.664_535_259_100_375_7e-15, -60.0, 12.0], 60.0 / 72.0, Vec::new()));
        assert_eq!(shown.value, 0.0);
        assert_eq!((neat(-5.9999999999, 72.0), neat(0.123_456_789, 1.0)), (-6.0, 0.123_456_789), "real digits stay");
    }

    #[test]
    fn steps_become_switches_choices_and_whole_numbers() {
        let words = |w: &[&str]| w.iter().map(|w| (*w).to_owned()).collect::<Vec<_>>();
        assert_eq!(round_trip(&said(1, [1.0, 0.0, 1.0], 1.0, words(&["Off", "On"]))).0.kind, PluginParamKind::Switch);
        let (shown, back) = round_trip(&said(1, [0.0, 0.0, 1.0], 1.0, words(&["Low Pass", "High Pass"])));
        assert_eq!((shown.kind, shown.value, back), (PluginParamKind::Choice(words(&["Low Pass", "High Pass"])), 1.0, 1.0));
        let (shown, back) = round_trip(&said(24, [-5.0, -12.0, 12.0], 7.0 / 24.0, (-12..=12).map(|i| i.to_string()).collect()));
        assert!(matches!(shown.kind, PluginParamKind::Number { min: -12.0, max: 12.0, decimals: 0, .. }), "{shown:?}");
        assert!((back - 7.0 / 24.0).abs() < 1e-9);
    }
}
