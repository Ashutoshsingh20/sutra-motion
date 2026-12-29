//! Speed ramps: the Time Remapping effect's Speed keyframes as a map between media time and
//! timeline time. This is the only place that does the maths; everything else asks the
//! [`TrackItem`](crate::TrackItem) (`source_time_at`, `media_after`, `timeline_span`, `advance_in`, ..).
//!
//! # Meaning
//!
//! Speed keyframes lie at **media** time, like every keyframe of a clip, so they stay on the footage
//! when the clip is trimmed, split or slipped. `r(m)` is the keyframed speed at media time `m` (1.0 =
//! 100 %), interpolated as the keyframes say. Playing the media from `a` to `b` takes `∫ dm / r(m)`
//! over `[a, b]`, divided by the clip's constant speed, which multiplies the ramp.
//!
//! [`SpeedRamp::warp`] is that integral from the first keyframe ("warped" media time), and
//! [`SpeedRamp::unwarp`] is its inverse. Both depend on the keyframes alone, never on the clip's in
//! point or on where playback started, so a frame shows the same media whether it is reached by
//! playing, scrubbing or exporting, and whichever piece of a split clip shows it.
//!
//! # Exactness
//!
//! Between keyframes the speed is constant (hold) or linear in media time, and both integrals have a
//! closed form that is inverted in closed form too. An eased segment (Bezier, Ease In / Out) has none:
//! it is cut into [`EASE_STEPS`] equal stretches of media, each linear between the eased speeds at its
//! ends. The subdivision is fixed, so it is part of the definition and not an approximation that could
//! differ between two evaluations. At a keyframe both directions give the keyframe exactly.
//!
//! # Out of scope
//!
//! A ramp cannot stop or run backwards: a speed below [`MIN_RAMP_SPEED`] (zero and negative values
//! included) plays at [`MIN_RAMP_SPEED`]. Reversing a whole clip (`TrackItem::reverse`) and holding a
//! frame (`TrackItem::frame_hold`) work with a ramp as they do without one.

use std::cell::RefCell;
use std::sync::Arc;

use filmcraft_time::Tick;

use crate::keyframe::{self, Interpolation, Keyframe, Param};

/// Slowest speed inside a ramp (1 %). See the module's "Out of scope".
pub const MIN_RAMP_SPEED: f64 = 0.01;
/// Fastest speed inside a ramp (10 000 %, the parameter's own maximum).
pub const MAX_RAMP_SPEED: f64 = 100.0;
/// Linear stretches an eased segment is cut into.
const EASE_STEPS: u32 = 512;
/// Ramps each thread keeps compiled.
const CACHED: usize = 32;

/// A media time finer than a tick: `tick + frac`, with `frac` within ±0.5.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MediaTime {
    pub tick: Tick,
    pub frac: f64,
}

impl MediaTime {
    /// `base + offset`, rounded to the nearest tick with the rest kept.
    fn offset(base: Tick, offset: f64) -> Self {
        let whole = offset.round();
        // (the cast saturates, and so does the sum: an extreme ramp cannot overflow)
        let frac = if whole.is_finite() { offset - whole } else { 0.0 };
        Self { tick: Tick(base.0.saturating_add(whole as i64)), frac }
    }
}

impl From<Tick> for MediaTime {
    fn from(tick: Tick) -> Self {
        Self { tick, frac: 0.0 }
    }
}

/// A stretch of media `[m, m + len]` whose speed is linear from `r0` to `r1`. `m` and `w` are media
/// and warped time from the ramp's first keyframe; `dw` is the stretch's warped length.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Piece {
    m: f64,
    len: f64,
    r0: f64,
    r1: f64,
    w: f64,
    dw: f64,
}

/// `ln(1 + y) / y`, and `(e^y - 1) / y`: both 1 at `y = 0`, where the speed is constant.
fn ln_1p_ratio(y: f64) -> f64 {
    if y.abs() < 1e-9 { 1.0 - y / 2.0 } else { y.ln_1p() / y }
}
fn exp_m1_ratio(y: f64) -> f64 {
    if y.abs() < 1e-9 { 1.0 + y / 2.0 } else { y.exp_m1() / y }
}

impl Piece {
    fn new(m: f64, len: f64, r0: f64, r1: f64, w: f64) -> Self {
        let mut p = Self { m, len, r0, r1, w, dw: f64::INFINITY };
        p.dw = p.warp(len);
        p
    }
    fn slope(&self) -> f64 {
        (self.r1 - self.r0) / self.len
    }
    /// Warped time from the start of the piece to `dm` into it: `∫ dx / (r0 + k·x)`.
    fn warp(&self, dm: f64) -> f64 {
        let flat = dm / self.r0;
        if self.r0 == self.r1 { flat } else { flat * ln_1p_ratio(self.slope() * flat) }.clamp(0.0, self.dw)
    }
    /// The inverse of [`Self::warp`].
    fn unwarp(&self, dw: f64) -> f64 {
        let flat = dw * self.r0;
        if self.r0 == self.r1 { flat } else { flat * exp_m1_ratio(self.slope() * dw) }.clamp(0.0, self.len)
    }
}

/// The compiled Speed keyframes of one clip.
#[derive(Clone, Debug, PartialEq)]
pub struct SpeedRamp {
    /// Media time of the first keyframe: where both media and warped offsets are 0.
    origin: Tick,
    /// Speed before the first and after the last keyframe.
    before: f64,
    after: f64,
    /// Media and warped offset of the last keyframe.
    end_m: f64,
    end_w: f64,
    pieces: Vec<Piece>,
}

impl SpeedRamp {
    /// The ramp of a Speed parameter (percent), or `None` when it has no keyframes. Compiled ramps are
    /// kept per thread, so asking for one frame after another costs a comparison.
    pub fn of(speed: &Param) -> Option<Arc<Self>> {
        thread_local! {
            static CACHE: RefCell<Vec<(Vec<Keyframe>, Arc<SpeedRamp>)>> = const { RefCell::new(Vec::new()) };
        }
        let keys = speed.keyframes.as_slice();
        if keys.is_empty() {
            return None;
        }
        CACHE.with(|c| {
            let mut c = c.borrow_mut();
            if let Some(i) = c.iter().position(|(k, _)| k == keys) {
                // most recently used last
                if i + 1 < c.len() {
                    let hit = c.remove(i);
                    c.push(hit);
                }
                return c.last().map(|(_, r)| r.clone());
            }
            let ramp = Arc::new(Self::compile(keys)?);
            if c.len() >= CACHED {
                c.remove(0);
            }
            c.push((keys.to_vec(), ramp.clone()));
            Some(ramp)
        })
    }

    fn compile(keys: &[Keyframe]) -> Option<Self> {
        let value = |k: &Keyframe| k.value.as_f64().filter(|v| v.is_finite()).unwrap_or(100.0) / 100.0;
        let limit = |v: f64| v.clamp(MIN_RAMP_SPEED, MAX_RAMP_SPEED);
        let first = keys.first()?;
        let mut ramp = Self { origin: first.time, before: limit(value(first)), after: limit(value(first)), end_m: 0.0, end_w: 0.0, pieces: Vec::new() };
        let mut a = first;
        for b in &keys[1..] {
            // (a damaged project can hold keyframes out of order: the earlier one wins)
            if b.time <= a.time {
                continue;
            }
            let len = (b.time.0 as f64) - (a.time.0 as f64);
            let (va, vb) = (value(a).min(MAX_RAMP_SPEED), value(b).min(MAX_RAMP_SPEED));
            if a.interp == Interpolation::Hold || !a.value.interpolates() || va == vb {
                ramp.push(len, limit(va), limit(va));
            } else if keyframe::is_eased(a, b) {
                let at = |i: u32| limit(va + (vb - va) * keyframe::ease(a, b, f64::from(i) / f64::from(EASE_STEPS)));
                for i in 0..EASE_STEPS {
                    ramp.push(len / f64::from(EASE_STEPS), at(i), at(i + 1));
                }
            } else {
                // linear, except where it dips below the slowest speed
                let cross = (MIN_RAMP_SPEED - va) / (vb - va);
                if cross > 0.0 && cross < 1.0 {
                    ramp.push(len * cross, limit(va), MIN_RAMP_SPEED);
                    ramp.push(len * (1.0 - cross), MIN_RAMP_SPEED, limit(vb));
                } else {
                    ramp.push(len, limit(va), limit(vb));
                }
            }
            // the keyframe itself, not the sum of its pieces
            ramp.end_m = b.time.0 as f64 - ramp.origin.0 as f64;
            ramp.after = limit(vb);
            a = b;
        }
        Some(ramp)
    }

    fn push(&mut self, len: f64, r0: f64, r1: f64) {
        let p = Piece::new(self.end_m, len, r0, r1, self.end_w);
        self.end_m += len;
        self.end_w += p.dw;
        self.pieces.push(p);
    }

    fn offset_of(&self, m: MediaTime) -> f64 {
        (m.tick.0 as i128 - self.origin.0 as i128) as f64 + m.frac
    }

    /// Warped time of media time `m`: how long the ramp takes from its first keyframe to `m` at a clip
    /// speed of 100 %, in ticks (negative before the first keyframe). Strictly increasing.
    pub fn warp(&self, m: MediaTime) -> f64 {
        let x = self.offset_of(m);
        if x <= 0.0 {
            return x / self.before;
        }
        if x >= self.end_m {
            return self.end_w + (x - self.end_m) / self.after;
        }
        match self.pieces.partition_point(|p| p.m <= x).checked_sub(1).and_then(|i| self.pieces.get(i)) {
            Some(p) => p.w + p.warp(x - p.m),
            None => 0.0,
        }
    }

    /// Media time at warped time `w`: the inverse of [`Self::warp`].
    pub fn unwarp(&self, w: f64) -> MediaTime {
        let x = if w <= 0.0 {
            w * self.before
        } else if w >= self.end_w {
            self.end_m + (w - self.end_w) * self.after
        } else {
            match self.pieces.partition_point(|p| p.w <= w).checked_sub(1).and_then(|i| self.pieces.get(i)) {
                Some(p) => p.m + p.unwarp(w - p.w),
                None => 0.0,
            }
        };
        MediaTime::offset(self.origin, x)
    }

    /// The ramp's speed (1.0 = 100 %) at media time `m`, without the clip's constant speed.
    pub fn speed_at(&self, m: MediaTime) -> f64 {
        let x = self.offset_of(m);
        if x < 0.0 {
            return self.before;
        }
        if x >= self.end_m {
            return self.after;
        }
        match self.pieces.partition_point(|p| p.m <= x).checked_sub(1).and_then(|i| self.pieces.get(i)) {
            Some(p) => p.r0 + p.slope() * (x - p.m),
            None => self.before,
        }
    }
}

/// A ramped clip's clock: where in the media it is at each timeline time. Reading many times of one
/// clip (a block of sound) builds it once.
#[derive(Clone, Debug)]
pub struct RampClock {
    ramp: Arc<SpeedRamp>,
    start: Tick,
    /// The clip's constant speed (absolute).
    speed: f64,
    reverse: bool,
    /// Warped time of the clip's in and out points.
    w_in: f64,
    w_out: f64,
}

impl RampClock {
    pub(crate) fn new(ramp: Arc<SpeedRamp>, it: &crate::TrackItem) -> Self {
        let speed = it.speed.abs();
        let w_in = ramp.warp(MediaTime { tick: it.source_in, frac: it.source_in_frac });
        Self { start: it.start, speed, reverse: it.reverse, w_in, w_out: w_in + it.duration.0 as f64 * speed, ramp }
    }
    /// The media position at timeline time `t`. A reversed clip starts at its out point and comes down.
    pub fn position_at(&self, t: Tick) -> MediaTime {
        let played = (t.0 as i128 - self.start.0 as i128) as f64 * self.speed;
        self.ramp.unwarp(if self.reverse { self.w_out - played } else { self.w_in + played })
    }
    /// Timeline ticks from the clip's start to where its position is `m`: the inverse of
    /// [`Self::position_at`]. Outside the clip's media it lies outside the clip.
    pub fn played_at(&self, m: MediaTime) -> f64 {
        let w = self.ramp.warp(m);
        (if self.reverse { self.w_out - w } else { w - self.w_in }) / self.speed.max(1e-9)
    }
    /// The clip's out point.
    pub fn source_out(&self) -> MediaTime {
        self.ramp.unwarp(self.w_out)
    }
    /// Media reached after playing `d` timeline ticks forwards from `m` (backwards when negative).
    pub fn media_after(&self, m: MediaTime, d: Tick) -> MediaTime {
        self.ramp.unwarp(self.ramp.warp(m) + d.0 as f64 * self.speed)
    }
    /// Timeline ticks the clip takes to play the media from `from` to `to` (negative when `to` is
    /// earlier).
    pub fn timeline_span(&self, from: MediaTime, to: MediaTime) -> f64 {
        (self.ramp.warp(to) - self.ramp.warp(from)) / self.speed.max(1e-9)
    }
    /// The clip's speed at media time `m`, its constant speed included.
    pub fn speed_at(&self, m: MediaTime) -> f64 {
        self.ramp.speed_at(m) * self.speed
    }
}

#[cfg(test)]
mod tests;
