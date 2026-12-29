//! The thread that owns an open plug-in, and the handle the mixer talks to it through.
//!
//! Buffers are handed back and forth under a lock and reused, so a block costs two copies and no
//! memory. The caller waits for the answer, but never longer than it says: after that the thread is
//! left to itself. It closes the plug-in if the plug-in ever returns.

use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use filmcraft_project::effect::plugin::AudioUnitId;
use filmcraft_render::audio_fx::plugins::{ParamEvent, PluginError, PluginInstance};

use super::unit::Unit;

/// A parameter as the project knows it, and what it is to the plug-in.
#[derive(Clone, Debug, PartialEq)]
pub struct Param {
    /// `p` and the number.
    pub id: String,
    pub number: u32,
    /// Added to a project value: the plug-in's number for the first name of a choice.
    pub base: f32,
    pub min: f32,
    pub max: f32,
    /// The range depends on the sample rate.
    pub hertz: bool,
}

impl Param {
    fn held(&self, value: f32) -> f32 {
        value.max(self.min).min(self.max)
    }
    /// The plug-in's value for a project value.
    pub fn plugin_value(&self, project: f32) -> f32 {
        self.held(project + self.base)
    }
    /// Give `unit` a project value, unless it has it already. Some plug-ins start with a value
    /// outside their own range; the project shows the nearest one inside, which must not replace it.
    pub fn give(&self, unit: &mut Unit, project: f32) -> Result<(), PluginError> {
        let v = self.plugin_value(project);
        if unit.value(self.number).is_some_and(|now| self.held(now) == v) { Ok(()) } else { unit.set_value(self.number, v) }
    }
}

/// How to open a plug-in for sound.
#[derive(Clone)]
pub struct Order {
    pub unit: AudioUnitId,
    pub sample_rate: u32,
    pub channels: usize,
    pub block: usize,
    pub offline: bool,
    pub state: Vec<u8>,
    /// Sorted by id.
    pub params: Arc<Vec<Param>>,
    /// Project values by position in `params`.
    pub values: Vec<(usize, f32)>,
    pub wait: Duration,
}

/// The open plug-in: one unit for all channels, or one per channel for a plug-in that only takes a
/// single channel.
struct Rig {
    units: Vec<Unit>,
    params: Vec<Param>,
}

impl Rig {
    fn open(o: &Order) -> Result<Self, PluginError> {
        let one = |channels: usize| -> Result<Unit, PluginError> {
            let mut u = Unit::open(o.unit, o.wait)?;
            u.configure(o.sample_rate, channels, o.block, o.offline)?;
            if !o.state.is_empty() {
                u.set_state(&o.state)?;
            }
            u.start()?;
            Ok(u)
        };
        let units = match one(o.channels) {
            Ok(u) => vec![u],
            Err(PluginError::Unsupported(_) | PluginError::Failed(_)) if o.channels > 1 => {
                (0..o.channels).map(|_| one(1)).collect::<Result<_, _>>().map_err(|e| match e {
                    PluginError::Unsupported(_) => PluginError::Unsupported(format!("it does not take {} channels", o.channels)),
                    e => e,
                })?
            }
            Err(e) => return Err(e),
        };
        let mut params = o.params.to_vec();
        if let Some(u) = units.first() {
            for p in params.iter_mut().filter(|p| p.hertz) {
                if let Some((min, max)) = u.range(p.number).filter(|(min, max)| min < max) {
                    (p.min, p.max) = (min, max);
                }
            }
        }
        let mut rig = Self { units, params };
        for (p, value) in o.values.iter().filter_map(|(i, v)| Some((rig.params.get(*i)?, *v))) {
            rig.units.iter_mut().try_for_each(|u| p.give(u, value))?;
        }
        Ok(rig)
    }

    fn set(&mut self, param: usize, value: f32) -> Result<(), PluginError> {
        let Some(p) = self.params.get(param) else { return Ok(()) };
        let v = p.plugin_value(value);
        self.units.iter_mut().try_for_each(|u| u.set_value(p.number, v))
    }

    fn latency(&self, sample_rate: u32) -> usize {
        let s = self.units.iter().map(Unit::latency).fold(0.0, f64::max);
        // more than this is no latency; the mixer refuses a graph with ten seconds
        (s.min(10.0) * f64::from(sample_rate)).round() as usize
    }

    fn tail(&self) -> f64 {
        self.units.iter().map(Unit::tail).fold(0.0, f64::max)
    }

    fn render(&mut self, input: &[Vec<f32>], events: &[ParamEvent], output: &mut [Vec<f32>]) -> Result<(), PluginError> {
        let n = input.first().map_or(0, Vec::len);
        let (mut from, mut next) = (0, 0);
        while from < n {
            while let Some(e) = events.get(next).filter(|e| e.offset <= from) {
                self.set(e.param, e.value)?;
                next += 1;
            }
            // up to the next change
            let to = events.get(next).map_or(n, |e| e.offset.min(n));
            if let [all] = self.units.as_mut_slice() {
                all.render(input, output, from, to - from)?;
            } else {
                for ((u, x), y) in self.units.iter_mut().zip(input.chunks(1)).zip(output.chunks_mut(1)) {
                    u.render(x, y, from, to - from)?;
                }
            }
            from = to;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Phase {
    /// The thread works: it opens the plug-in or renders the block on the desk.
    #[default]
    Working,
    Idle,
    /// The handle is gone, or gave up.
    Over,
}

/// What the thread and the handle share.
#[derive(Default)]
struct Desk {
    phase: Phase,
    input: Vec<Vec<f32>>,
    output: Vec<Vec<f32>>,
    events: Vec<ParamEvent>,
    result: Option<Result<(), PluginError>>,
    latency: usize,
    tail: f64,
}

type Shared = Arc<(Mutex<Desk>, Condvar)>;

fn lock(s: &Shared) -> MutexGuard<'_, Desk> {
    s.0.lock().unwrap_or_else(PoisonError::into_inner)
}

/// An open plug-in.
pub struct Worker {
    shared: Shared,
    ids: Vec<String>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        lock(&self.shared).phase = Phase::Over;
        self.shared.1.notify_all();
    }
}

impl Worker {
    pub fn open(order: Order) -> Result<Self, PluginError> {
        let silence = vec![vec![0.0; order.block]; order.channels];
        let desk = Desk { input: silence.clone(), output: silence, ..Default::default() };
        let shared: Shared = Arc::new((Mutex::new(desk), Condvar::new()));
        let ids = order.params.iter().map(|p| p.id.clone()).collect();
        let wait = order.wait;
        let theirs = shared.clone();
        std::thread::Builder::new()
            .name("audio-plug-in".into())
            .spawn(move || work(&order, &theirs))
            .map_err(|e| PluginError::Failed(format!("no thread for it: {e}")))?;
        let mut w = Self { shared, ids };
        w.answer(wait)?;
        Ok(w)
    }

    /// Wait until the thread is done with what it was given.
    fn answer(&mut self, wait: Duration) -> Result<(), PluginError> {
        let (mut g, _) = self.shared.1.wait_timeout_while(lock(&self.shared), wait, |d| d.phase == Phase::Working).unwrap_or_else(PoisonError::into_inner);
        if g.phase == Phase::Working {
            g.phase = Phase::Over;
            return Err(PluginError::TimedOut);
        }
        g.result.take().unwrap_or(Err(PluginError::Crashed))
    }
}

impl PluginInstance for Worker {
    fn params(&self) -> &[String] {
        &self.ids
    }
    fn latency(&self) -> usize {
        lock(&self.shared).latency
    }
    fn tail(&self) -> f64 {
        lock(&self.shared).tail
    }
    fn render(&mut self, input: &[Vec<f32>], events: &[ParamEvent], output: &mut [Vec<f32>], wait: Duration) -> Result<(), PluginError> {
        {
            let mut g = lock(&self.shared);
            if g.phase != Phase::Idle {
                return Err(PluginError::TimedOut);
            }
            for (a, b) in g.input.iter_mut().zip(input) {
                a.clone_from(b);
            }
            events.clone_into(&mut g.events);
            g.phase = Phase::Working;
            self.shared.1.notify_all();
        }
        self.answer(wait)?;
        for (a, b) in output.iter_mut().zip(&lock(&self.shared).output) {
            a.clone_from(b);
        }
        Ok(())
    }
}

/// Says that the thread is over, also when a panic ends it.
struct Leave<'a>(&'a Shared);

impl Drop for Leave<'_> {
    fn drop(&mut self) {
        lock(self.0).phase = Phase::Over;
        self.0.1.notify_all();
    }
}

fn work(order: &Order, shared: &Shared) {
    let _leave = Leave(shared);
    let mut rig = match Rig::open(order) {
        Ok(rig) => rig,
        Err(e) => {
            lock(shared).result = Some(Err(e));
            return;
        }
    };
    let mut done: Result<(), PluginError> = Ok(());
    let (mut latency, tail) = (rig.latency(order.sample_rate), rig.tail());
    loop {
        let mut g = lock(shared);
        if g.phase == Phase::Over {
            return;
        }
        (g.latency, g.tail) = (latency, tail);
        g.result = Some(std::mem::replace(&mut done, Ok(())));
        g.phase = Phase::Idle;
        shared.1.notify_all();
        let mut g = shared.1.wait_while(g, |d| d.phase == Phase::Idle).unwrap_or_else(PoisonError::into_inner);
        if g.phase == Phase::Over {
            return;
        }
        let (input, mut output, events) = (std::mem::take(&mut g.input), std::mem::take(&mut g.output), std::mem::take(&mut g.events));
        drop(g);
        done = rig.render(&input, &events, &mut output);
        if !events.is_empty() {
            // some plug-ins look further ahead with other settings
            latency = rig.latency(order.sample_rate);
        }
        let mut g = lock(shared);
        (g.input, g.output, g.events) = (input, output, events);
    }
}

/// Run `f`, which opens a plug-in, on a thread of its own and wait at most `limit` for it.
pub fn within<R: Send + 'static>(limit: Duration, f: impl FnOnce() -> Result<R, PluginError> + Send + 'static) -> Result<R, PluginError> {
    let (send, receive) = std::sync::mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("audio-plug-in".into())
        .spawn(move || drop(send.send(f())))
        .map_err(|e| PluginError::Failed(format!("no thread for it: {e}")))?;
    match receive.recv_timeout(limit) {
        Ok(r) => r,
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Err(PluginError::TimedOut),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Err(PluginError::Crashed),
    }
}
