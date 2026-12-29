//! Audio plug-ins in the mix: the interface a plug-in system implements, and the audio effect that
//! runs one plug-in.
//!
//! This crate knows nothing about a particular plug-in system. The program hands one over with
//! [`set_host`] at start (`filmcraft-platform` has the one for Audio Units and VST3); without one, every
//! plug-in counts as not installed and its sound passes unchanged.
//!
//! [`PluginEffect`] stands between the mixer and a plug-in, and keeps these promises:
//!
//! * **The same sound however the mix is requested.** A plug-in always gets blocks of
//!   [`BLOCK`] samples counted from the start of its chain, so playback and export hand it the same
//!   blocks. That costs [`BLOCK`] samples of latency, which the mixer compensates like any other.
//! * **A failure is a bypass, never a hole.** When a plug-in crashes, hangs, returns an error or
//!   sends something that is not a number, the sound goes on without it, still in time, and the
//!   failure is on [`problems`] under the plug-in's name.
//! * **Too slow only counts while playing.** A plug-in that cannot keep up with playback is bypassed
//!   there and still used by exports, which can wait for it.

use std::cell::Cell;
use std::collections::{BTreeMap, HashMap};
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};
use std::time::Duration;

use filmcraft_audio_dsp::{AudioEffect, ParamSpec};
use filmcraft_project::effect::plugin::{self, PluginRecord, PluginState};
use filmcraft_project::{EffectDef, EffectInstance, EffectKind, ParamDef, ParamKind, ParamValue};
use filmcraft_time::Tick;

/// The same while scrubbing, where the warm-up runs inside the sound device's callback.
const MAX_SCRUB_TAIL_S: f64 = 0.25;
/// Samples a plug-in is given at a time.
pub const BLOCK: usize = 512;
/// Longest a plug-in's tail is warmed up for when playback starts in the middle (seconds), as for
/// the built-in delays.
pub const MAX_TAIL_S: f64 = 8.0;
/// Chains (and mixer graphs) with plug-ins that stay open when nobody uses them, and for how long
/// the ones past that number do.
pub(crate) const MAX_IDLE: usize = 8;
pub(crate) const IDLE: Duration = Duration::from_secs(5);
/// A plug-in is too slow once it has cost this much more time than its sound lasts (seconds).
const TOO_SLOW_S: f64 = 1.0;
/// Blocks at the start of a chain that do not count as slow: plug-ins load things then.
const UNTIMED_BLOCKS: u32 = 4;
/// A chain with plug-ins goes on over a jump forward of at most this (seconds). Playback jumps like
/// that after a dropout; starting over, with a warm-up as long as the plug-in's tail, would take
/// longer than playback is ahead and cause the next one.
const MAX_JUMP_S: i64 = 2;
/// Longest to wait for another plug-in while playing when one did not answer a moment ago: they often
/// share a process, and waiting for each in turn would be a long silence.
const HURRY: Duration = Duration::from_millis(100);
/// How long "a moment ago" is.
const HUNG: Duration = Duration::from_secs(3);
/// How often one chain replaces a plug-in that was taken down by another one's crash.
const MAX_INTERRUPTIONS: u32 = 3;

// ------------------------------------------------------------------------------------- the host

/// Why a plug-in is not heard. Reads as the end of a sentence that starts with its name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PluginError {
    Missing,
    /// It cannot do what was asked (channels, sample rate, settings of another plug-in).
    Unsupported(String),
    Failed(String),
    Crashed,
    /// It was taken down by the crash of another plug-in.
    Interrupted,
    TimedOut,
    TooSlow,
    NotFinite,
}

impl std::fmt::Display for PluginError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing => f.write_str("is not installed on this computer"),
            Self::Unsupported(why) => write!(f, "cannot be used here: {why}"),
            Self::Failed(why) => write!(f, "reported an error: {why}"),
            Self::Crashed => f.write_str("crashed"),
            Self::Interrupted => f.write_str("was stopped by the crash of another plug-in"),
            Self::TimedOut => f.write_str("stopped responding"),
            Self::TooSlow => f.write_str("is too slow to play in real time"),
            Self::NotFinite => f.write_str("sent sound that is not valid"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginInfo {
    /// The effect id ([`plugin::AudioUnitId::effect_id`], or [`plugin::VST3_PREFIX`] and a class).
    pub id: String,
    pub name: String,
    pub maker: String,
    pub version: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PluginParamKind {
    Number { min: f64, max: f64, unit: String, decimals: u8 },
    Switch,
    Choice(Vec<String>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct PluginParam {
    /// Stored in projects: the plug-in's own number for the parameter behind a `p`.
    pub id: String,
    pub label: String,
    pub group: Option<String>,
    pub kind: PluginParamKind,
    /// The value it has now: a number, 0 or 1 for a switch, the index of a choice.
    pub value: f64,
    /// The plug-in allows changes while it plays.
    pub animatable: bool,
}

/// What opening a plug-in tells about it.
#[derive(Clone, Debug, PartialEq)]
pub struct PluginDescription {
    pub info: PluginInfo,
    pub params: Vec<PluginParam>,
    /// Parameters past the most an effect can show. They keep the values in `state`.
    pub hidden_params: usize,
    /// Its settings, as it saves them.
    pub state: Vec<u8>,
    /// Names of the presets it comes with.
    pub presets: Vec<String>,
    pub latency_seconds: f64,
    pub tail_seconds: f64,
    /// It runs in a process of its own, so its crash cannot take the program with it.
    pub separate_process: bool,
}

/// How to open a plug-in for a chain.
pub struct PluginConfig<'a> {
    pub id: &'a str,
    pub sample_rate: u32,
    pub channels: usize,
    /// Largest block [`PluginInstance::render`] will ask for.
    pub block: usize,
    pub state: &'a PluginState,
    /// Values that go on top of `state`, by parameter id.
    pub params: &'a [(String, f32)],
    pub mode: Mode,
    /// Longest to wait for it to open.
    pub wait: Duration,
}

/// A change of a parameter inside a block.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ParamEvent {
    /// First sample of the block with the new value. Events come in order.
    pub offset: usize,
    /// Position in [`PluginInstance::params`].
    pub param: usize,
    pub value: f32,
}

/// An open plug-in, ready to be given sound.
pub trait PluginInstance: Send {
    /// Its parameter ids, sorted.
    fn params(&self) -> &[String];
    /// Delay of its output in samples, with the settings it has now.
    fn latency(&self) -> usize;
    /// Seconds its sound goes on after the input ends.
    fn tail(&self) -> f64;
    /// Run one block: every channel of `input` and `output` has the same length. Waits at most
    /// `wait`. After an error the instance is not used again.
    fn render(&mut self, input: &[Vec<f32>], events: &[ParamEvent], output: &mut [Vec<f32>], wait: Duration) -> Result<(), PluginError>;
}

/// A plug-in system.
pub trait PluginHost: Send + Sync {
    /// The effect plug-ins on this computer, by maker and name. Does not open any.
    fn list(&self) -> Vec<PluginInfo>;
    /// Look for plug-ins again.
    fn rescan(&self) -> Vec<PluginInfo>;
    /// It is still looking, so [`PluginHost::list`] may be short of some.
    fn searching(&self) -> bool {
        false
    }
    /// Plug-in files that could not be read, and why (the end of a sentence that starts with the file).
    fn unreadable(&self) -> Vec<(String, String)> {
        Vec::new()
    }
    /// Open a plug-in, with `state` if there is one, and say what it is.
    fn describe(&self, id: &str, state: Option<&PluginState>) -> Result<PluginDescription, PluginError>;
    /// Open a plug-in and switch it to one of the presets it comes with.
    fn describe_preset(&self, id: &str, preset: usize) -> Result<PluginDescription, PluginError>;
    /// The settings the plug-in saves when it has `state` and then `params`.
    fn save_state(&self, id: &str, state: &PluginState, params: &[(String, f32)]) -> Result<Vec<u8>, PluginError>;
    fn create(&self, config: &PluginConfig) -> Result<Box<dyn PluginInstance>, PluginError>;
}

static HOST: RwLock<Option<Arc<dyn PluginHost>>> = RwLock::new(None);

/// Set the plug-in system (once, when the program starts).
pub fn set_host(host: Option<Arc<dyn PluginHost>>) {
    let resolver = host.clone().map(|h| -> plugin::Resolver {
        Arc::new(move |id| match h.describe(id, None) {
            Ok(d) => {
                lock(&BOARD).get_or_insert_default().presets.insert(id.to_owned(), d.presets.as_slice().into());
                Some(definition(&d))
            }
            Err(e) => {
                log::warn!("audio plug-in {id} {e}");
                lock(&BOARD).get_or_insert_default().unopened.insert(id.to_owned(), e);
                None
            }
        })
    });
    *HOST.write().unwrap_or_else(PoisonError::into_inner) = host;
    *lock(&BOARD) = None;
    plugin::set_resolver(resolver);
}

pub fn host() -> Option<Arc<dyn PluginHost>> {
    HOST.read().unwrap_or_else(PoisonError::into_inner).clone()
}

/// The effect definition of a plug-in, and what a new instance keeps in the project.
fn definition(d: &PluginDescription) -> (EffectDef, PluginRecord) {
    use plugin::intern;
    let params = d
        .params
        .iter()
        .map(|p| {
            let (kind, default) = match &p.kind {
                PluginParamKind::Number { min, max, unit, decimals } => (
                    ParamKind::Float { min: *min, max: *max, soft_min: *min, soft_max: *max, unit: intern(unit), decimals: *decimals },
                    ParamValue::Float(p.value),
                ),
                PluginParamKind::Switch => (ParamKind::Bool, ParamValue::Bool(p.value >= 0.5)),
                PluginParamKind::Choice(names) => (ParamKind::Choice(plugin::intern_list(names)), ParamValue::Choice(p.value.max(0.0) as u32)),
            };
            ParamDef { id: intern(&p.id), label: intern(&p.label), kind, default, animatable: p.animatable, group: p.group.as_deref().map(intern) }
        })
        .collect();
    let def = EffectDef {
        id: intern(&d.info.id),
        name: intern(&d.info.name),
        kind: EffectKind::Audio,
        category: plugin::folder(&d.info.id),
        params,
        intrinsic: false,
        accelerated: false,
        float32: false,
        yuv: false,
    };
    let state = PluginState::new(&d.state).unwrap_or_else(|| {
        log::warn!("{}: its settings are {} bytes, too large to keep in a project; only its parameters are kept", d.info.name, d.state.len());
        PluginState::default()
    });
    (def, PluginRecord { name: d.info.name.clone(), maker: d.info.maker.clone(), version: d.info.version.clone(), state })
}

/// Wait at most `limit` until the plug-in systems have found everything there is. A caller that needs
/// the whole answer asks this first; a panel shows what there is so far.
pub fn settle(limit: Duration) {
    let until = std::time::Instant::now() + limit;
    while host().is_some_and(|h| h.searching()) && std::time::Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Look for plug-ins again: new ones are listed, ones that were missing or failed are tried again.
pub fn rescan() -> Vec<PluginInfo> {
    let Some(h) = host() else { return Vec::new() };
    let list = h.rescan();
    plugin::forget(|_| true);
    let failed: Vec<String> = problems().into_iter().map(|p| p.id).collect();
    if let Some(b) = lock(&BOARD).as_mut() {
        b.unopened.clear();
    }
    failed.iter().for_each(|id| retry(id));
    list
}

// ------------------------------------------------------------------------------------- mode

/// What the mix is for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Mode {
    /// Export and analysis: plug-ins get all the time they need.
    #[default]
    Offline,
    /// Mixed ahead of the sound device on a thread of its own.
    Playback,
    /// Mixed inside the sound device's callback, which must return at once.
    Scrub,
}

impl Mode {
    fn wait(self, playback: Duration) -> Duration {
        match self {
            Mode::Offline => Duration::from_secs(30),
            Mode::Playback if lock(&BOARD).as_ref().and_then(|b| b.hung).is_some_and(|t| t.elapsed() < HUNG) => HURRY,
            Mode::Playback => playback,
            Mode::Scrub => HURRY,
        }
    }
    fn open_wait(self) -> Duration {
        self.wait(Duration::from_secs(5))
    }
    /// The first blocks may take longer: some plug-ins load things then.
    fn block_wait(self, first: bool) -> Duration {
        self.wait(Duration::from_millis(if first { 2_000 } else { 500 }))
    }
}

/// How many samples a chain that would next play sample `next` can skip to play sample `start`.
pub(crate) fn jump(next: i64, start: i64, sample_rate: u32) -> Option<usize> {
    let ahead = start.checked_sub(next)?;
    (0..=MAX_JUMP_S * i64::from(sample_rate)).contains(&ahead).then_some(ahead as usize)
}

thread_local! {
    static MODE: Cell<Mode> = const { Cell::new(Mode::Offline) };
}

/// What this thread is mixing for.
pub fn mode() -> Mode {
    MODE.get()
}

/// Run `f` as part of a mix for `mode`. Mixing hands work to other threads, so whoever does that
/// passes the mode on.
pub fn with_mode<R>(mode: Mode, f: impl FnOnce() -> R) -> R {
    struct Restore(Mode);
    impl Drop for Restore {
        fn drop(&mut self) {
            MODE.set(self.0);
        }
    }
    let _restore = Restore(MODE.replace(mode));
    f()
}

// ------------------------------------------------------------------------------------- problems

/// A plug-in that is, or was, not heard.
#[derive(Clone, Debug, PartialEq)]
pub struct Problem {
    pub id: String,
    pub name: String,
    pub error: PluginError,
    /// How many times it happened since the plug-in last got a new chance.
    pub count: u32,
    /// Grows with every report, so a caller can tell what is new.
    pub serial: u64,
    /// The last time it happened was in an export or analysis, not while playing.
    pub offline: bool,
}

impl Problem {
    /// The plug-in stays bypassed until [`retry`].
    pub fn bypassed(&self) -> bool {
        match self.error {
            PluginError::Crashed => self.count > 1,
            PluginError::TimedOut | PluginError::TooSlow => true,
            _ => false,
        }
    }
    /// What happened and what it means for the sound.
    pub fn message(&self) -> String {
        let after = match self.error {
            PluginError::Missing => "The sound passes through unchanged, and its settings are kept.",
            PluginError::TooSlow => "It is bypassed during playback. Exports still use it.",
            PluginError::Crashed if self.count < 2 => "It was started again.",
            PluginError::Crashed | PluginError::TimedOut => "It is bypassed until you choose Try Again.",
            _ => "The sound passes through unchanged.",
        };
        format!("{} {}. {after}", self.name, self.error)
    }
}

#[derive(Default)]
struct Board {
    problems: BTreeMap<String, Problem>,
    /// Plug-ins that could not be opened to learn their parameters.
    unopened: HashMap<String, PluginError>,
    /// The names of the presets of every plug-in that was opened.
    presets: HashMap<String, Arc<[String]>>,
    /// When a plug-in last did not answer in time.
    hung: Option<std::time::Instant>,
    /// Counts the new chances of a plug-in: chains made before one are not continued.
    epochs: HashMap<String, u64>,
}

static BOARD: Mutex<Option<Board>> = Mutex::new(None);
static SERIAL: AtomicU64 = AtomicU64::new(0);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Every plug-in with a problem, by id.
pub fn problems() -> Vec<Problem> {
    lock(&BOARD).as_ref().map(|b| b.problems.values().cloned().collect()).unwrap_or_default()
}

/// The serial of the newest report (0 before the first).
pub fn last_serial() -> u64 {
    SERIAL.load(Ordering::Acquire)
}

/// Why the plug-in could not be opened, if that was tried and failed.
pub fn unopened(id: &str) -> Option<PluginError> {
    lock(&BOARD).as_ref()?.unopened.get(id).cloned()
}

/// The presets a plug-in comes with, once it was opened.
pub fn presets(id: &str) -> Arc<[String]> {
    lock(&BOARD).as_ref().and_then(|b| b.presets.get(id)).cloned().unwrap_or_default()
}

/// Give a plug-in that is bypassed a new chance.
pub fn retry(id: &str) {
    let mut g = lock(&BOARD);
    let b = g.get_or_insert_default();
    b.hung = None;
    b.problems.remove(id);
    b.unopened.remove(id);
    *b.epochs.entry(id.to_owned()).or_default() += 1;
}

fn report(id: &str, name: &str, error: PluginError, mode: Mode) -> Problem {
    let mut g = lock(&BOARD);
    let b = g.get_or_insert_default();
    let serial = SERIAL.fetch_add(1, Ordering::AcqRel) + 1;
    let count = b.problems.get(id).filter(|p| p.error == error).map_or(0, |p| p.count) + 1;
    let p = Problem { id: id.to_owned(), name: name.to_owned(), error, count, serial, offline: mode == Mode::Offline };
    if count == 1 {
        log::warn!("audio plug-in: {}", p.message());
    }
    if p.error == PluginError::TimedOut {
        b.hung = Some(std::time::Instant::now());
    }
    b.problems.insert(id.to_owned(), p.clone());
    p
}

/// Whether the plug-in is bypassed for a mix in `mode`.
fn blocked(id: &str, mode: Mode) -> bool {
    lock(&BOARD).as_ref().and_then(|b| b.problems.get(id)).is_some_and(|p| p.bypassed() && !(p.error == PluginError::TooSlow && mode == Mode::Offline))
}

/// Add what makes one plug-in chain different from another to a chain's key.
pub(crate) fn hash_identity(e: &EffectInstance, h: &mut impl Hasher) {
    if !plugin::is_plugin(&e.effect) {
        return;
    }
    e.plugin.as_ref().map_or(0, |p| p.state.identity()).hash(h);
    lock(&BOARD).as_ref().and_then(|b| b.epochs.get(&e.effect)).copied().unwrap_or(0).hash(h);
    mode().hash(h);
}

// ------------------------------------------------------------------------------------- the effect

/// The parameter values of `e` at media time `t`, by id.
fn values(e: &EffectInstance, t: Tick) -> Vec<(String, f32)> {
    e.params.iter().map(|(id, p)| (id.clone(), p.scalar_at(t) as f32)).collect()
}

/// Copy the parameters of `e` at media time `t` to a [`PluginEffect`].
pub(crate) fn apply(d: &mut dyn AudioEffect, e: &EffectInstance, t: Tick) {
    for (id, p) in &e.params {
        d.set_param(id, p.scalar_at(t) as f32);
    }
}

/// The audio effect for a plug-in: always one, which passes the sound on when the plug-in cannot be
/// used.
pub(crate) fn create(e: &EffectInstance, t: Tick, sample_rate: u32, channels: usize) -> Box<dyn AudioEffect> {
    let mode = mode();
    let name =
        e.plugin.as_ref().map(|p| p.name.clone()).filter(|n| !n.is_empty()).or_else(|| e.def().map(|d| d.name.to_owned())).unwrap_or_else(|| e.effect.clone());
    if blocked(&e.effect, mode) {
        return Box::new(Bypass);
    }
    let setup =
        Setup { id: e.effect.clone(), name, sample_rate, channels: channels.max(1), state: e.plugin.as_ref().map(|p| p.state.clone()).unwrap_or_default() };
    let values = values(e, t);
    let opened = match setup.open(&values, mode) {
        // one more try, as for a crash later on; a second one bypasses it
        Err(PluginError::Crashed) if mode != Mode::Scrub => {
            report(&setup.id, &setup.name, PluginError::Crashed, mode);
            setup.open(&values, mode)
        }
        r => r,
    };
    match opened {
        Ok(instance) => Box::new(PluginEffect::new(setup, instance, &values)),
        // a cold plug-in is not waited for while scrubbing: the next position finds it warm
        Err(PluginError::TimedOut) if mode == Mode::Scrub => Box::new(Bypass),
        Err(error) => {
            report(&setup.id, &setup.name, error, mode);
            Box::new(Bypass)
        }
    }
}

struct Setup {
    id: String,
    name: String,
    sample_rate: u32,
    channels: usize,
    state: PluginState,
}

impl Setup {
    fn open(&self, params: &[(String, f32)], mode: Mode) -> Result<Box<dyn PluginInstance>, PluginError> {
        host().ok_or(PluginError::Missing)?.create(&PluginConfig {
            id: &self.id,
            sample_rate: self.sample_rate,
            channels: self.channels,
            block: BLOCK,
            state: &self.state,
            params,
            mode,
            wait: mode.open_wait(),
        })
    }
}

/// Stands in for a plug-in that is missing or bypassed.
struct Bypass;

impl AudioEffect for Bypass {
    fn id(&self) -> &'static str {
        "bypass"
    }
    fn params(&self) -> &'static [ParamSpec] {
        &[]
    }
    fn set_param(&mut self, _: &str, _: f32) -> bool {
        false
    }
    fn param(&self, _: &str) -> Option<f32> {
        None
    }
    fn reset(&mut self) {}
    fn process(&mut self, _: &mut [&mut [f32]]) {}
}

struct PluginEffect {
    setup: Setup,
    /// `None` once it failed.
    instance: Option<Box<dyn PluginInstance>>,
    /// The parameter ids of the instance, sorted, and the values it was last given.
    ids: Vec<String>,
    sent: Vec<f32>,
    events: Vec<ParamEvent>,
    /// The block being collected, and the one being played meanwhile.
    input: Vec<Vec<f32>>,
    output: Vec<Vec<f32>>,
    fill: usize,
    /// The plug-in's own latency when the chain was made.
    delay: usize,
    /// The last `delay` input samples per channel (a ring), for a bypass that stays in time.
    held: Vec<Vec<f32>>,
    held_at: usize,
    tail: f64,
    blocks: u32,
    /// Time spent beyond the length of the sound (seconds).
    behind: f64,
    interruptions: u32,
}

impl PluginEffect {
    /// `values` are what `instance` was opened with.
    fn new(setup: Setup, instance: Box<dyn PluginInstance>, values: &[(String, f32)]) -> Self {
        let ids = instance.params().to_vec();
        let mut sent = vec![f32::NAN; ids.len()];
        for (id, v) in values {
            if let Ok(i) = ids.binary_search(id) {
                sent[i] = *v;
            }
        }
        let block = vec![vec![0.0; BLOCK]; setup.channels];
        let delay = instance.latency();
        Self {
            sent,
            events: Vec::with_capacity(ids.len().max(16) * 2),
            input: block.clone(),
            output: block,
            fill: 0,
            delay,
            held: vec![vec![0.0; delay]; setup.channels],
            held_at: 0,
            tail: instance.tail(),
            blocks: 0,
            behind: 0.0,
            interruptions: 0,
            ids,
            setup,
            instance: Some(instance),
        }
    }

    /// Run the collected block.
    fn render_block(&mut self) {
        let mode = mode();
        // what goes in is always a number, so one bad sample upstream does not stay in the plug-in
        for x in self.input.iter_mut().flatten().filter(|x| !x.is_finite()) {
            *x = 0.0;
        }
        let result = self.run(mode);
        self.events.clear();
        self.blocks = self.blocks.saturating_add(1);
        let error = match result {
            Ok(true) => None,
            Ok(false) => {
                self.pass();
                return;
            }
            Err(e) => Some(e),
        };
        let error = error.or_else(|| self.output.iter().flatten().any(|x| !x.is_finite()).then_some(PluginError::NotFinite));
        if let Some(error) = error {
            self.instance = None;
            // a chain that stops while scrubbing tells nothing about the plug-in: the wait was too short
            if !(mode == Mode::Scrub && error == PluginError::TimedOut) {
                report(&self.setup.id, &self.setup.name, error, mode);
            }
            self.pass();
            return;
        }
        self.hold();
    }

    /// `Ok(false)`: there is no plug-in any more.
    fn run(&mut self, mode: Mode) -> Result<bool, PluginError> {
        let Some(instance) = self.instance.as_mut() else { return Ok(false) };
        let started = std::time::Instant::now();
        let wait = mode.block_wait(self.blocks < UNTIMED_BLOCKS);
        let error = match instance.render(&self.input, &self.events, &mut self.output, wait) {
            Ok(()) => {
                if mode != Mode::Offline && self.blocks >= UNTIMED_BLOCKS {
                    let length = BLOCK as f64 / f64::from(self.setup.sample_rate.max(1));
                    self.behind = (self.behind + started.elapsed().as_secs_f64() - length).max(0.0);
                    if self.behind > TOO_SLOW_S {
                        return Err(PluginError::TooSlow);
                    }
                }
                return Ok(true);
            }
            Err(e) => e,
        };
        // Start a plug-in that went down again, with the settings it had, and give it the same block.
        let again = match error {
            PluginError::Interrupted if self.interruptions < MAX_INTERRUPTIONS => {
                self.interruptions += 1;
                true
            }
            PluginError::Crashed if !blocked(&self.setup.id, mode) => {
                let problem = report(&self.setup.id, &self.setup.name, PluginError::Crashed, mode);
                if problem.bypassed() {
                    self.instance = None;
                    return Ok(false);
                }
                true
            }
            _ => false,
        };
        if !again {
            return Err(error);
        }
        let params: Vec<(String, f32)> = self.ids.iter().cloned().zip(self.sent.iter().copied()).filter(|(_, v)| !v.is_nan()).collect();
        let mut fresh = self.setup.open(&params, mode)?;
        fresh.render(&self.input, &[], &mut self.output, mode.block_wait(true)).map_err(|e| match e {
            // it went down with the very block that took it down before
            PluginError::Interrupted => PluginError::Crashed,
            e => e,
        })?;
        self.instance = Some(fresh);
        Ok(true)
    }

    /// Remember the end of the input for a later bypass.
    fn hold(&mut self) {
        if self.delay == 0 {
            return;
        }
        let from = BLOCK.saturating_sub(self.delay);
        let mut at = self.held_at;
        for (ring, input) in self.held.iter_mut().zip(&self.input) {
            at = self.held_at;
            // a delay longer than a block advances by a block; a shorter one is replaced whole
            for x in &input[from..] {
                ring[at] = *x;
                at = (at + 1) % self.delay;
            }
        }
        self.held_at = at;
    }

    /// Play the input itself, as late as the plug-in's output would have been.
    fn pass(&mut self) {
        let mut at = self.held_at;
        for ((ring, input), output) in self.held.iter_mut().zip(&self.input).zip(self.output.iter_mut()) {
            if self.delay == 0 {
                output.copy_from_slice(input);
                continue;
            }
            at = self.held_at;
            for (x, y) in input.iter().zip(output.iter_mut()) {
                *y = std::mem::replace(&mut ring[at], *x);
                at = (at + 1) % self.delay;
            }
        }
        self.held_at = at;
    }
}

impl AudioEffect for PluginEffect {
    fn id(&self) -> &'static str {
        "plugin"
    }
    fn params(&self) -> &'static [ParamSpec] {
        &[]
    }
    /// The change reaches the plug-in at the next sample that is processed.
    fn set_param(&mut self, id: &str, value: f32) -> bool {
        let Ok(param) = self.ids.binary_search_by(|p| p.as_str().cmp(id)) else { return false };
        if self.sent[param] != value && value.is_finite() {
            self.sent[param] = value;
            let same = |e: &ParamEvent| e.param == param && e.offset == self.fill;
            match self.events.iter_mut().rev().take_while(|e| e.offset == self.fill).find(|e| same(e)) {
                Some(e) => e.value = value,
                None => self.events.push(ParamEvent { offset: self.fill, param, value }),
            }
        }
        true
    }
    fn param(&self, id: &str) -> Option<f32> {
        self.ids.binary_search_by(|p| p.as_str().cmp(id)).ok().map(|i| self.sent[i]).filter(|v| !v.is_nan())
    }
    /// Chains are never rewound: a seek makes a new one, with a newly opened plug-in.
    fn reset(&mut self) {}
    fn process(&mut self, channels: &mut [&mut [f32]]) {
        let n = channels.iter().map(|c| c.len()).min().unwrap_or(0);
        let mut at = 0;
        while at < n {
            let k = (BLOCK - self.fill).min(n - at);
            for ((ch, input), output) in channels.iter_mut().zip(&mut self.input).zip(&self.output) {
                let ch = &mut ch[at..at + k];
                input[self.fill..self.fill + k].copy_from_slice(ch);
                ch.copy_from_slice(&output[self.fill..self.fill + k]);
            }
            self.fill += k;
            at += k;
            if self.fill == BLOCK {
                self.render_block();
                self.fill = 0;
            }
        }
    }
    fn latency(&self) -> usize {
        BLOCK + self.delay
    }
    fn tail(&self) -> f64 {
        let most = if mode() == Mode::Scrub { MAX_SCRUB_TAIL_S } else { MAX_TAIL_S };
        if self.tail.is_nan() { 0.0 } else { self.tail.clamp(0.0, most) }
    }
    fn outdated(&self) -> bool {
        self.instance.as_ref().is_some_and(|i| i.latency() != self.delay)
    }
}

#[cfg(test)]
#[path = "plugins_tests.rs"]
pub(crate) mod tests;
