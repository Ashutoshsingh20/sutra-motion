//! Following one object from picture to picture.
//!
//! The segmenter numbers the things of every picture afresh. [`Follower`] says which of them the
//! subject is, by where it should be now (its last place, moved on as it was moving), how much of
//! it is still there, and its colours. It would rather lose the subject than take something else
//! for it: the other things in the picture are followed too, and one of those is never the subject,
//! however well it fits the place where the subject was.
//!
//! All of this works on silhouettes of about [`GRID`] cells across; the matte itself is cut out
//! afterwards, of the numbers a [`Step`] names.

use std::sync::Arc;

use filmcraft_geom::Vec2;
use filmcraft_time::Tick;

use super::layers::{Joined, Layer, Part, View, Within};
use super::segment::{Matte, ObjectMap, Picture};

/// Cells along the longer side of a silhouette.
pub const GRID: usize = 192;

/// Colour levels a channel is sorted into.
const LEVELS: usize = 6;

/// The silhouette of something, on a coarse grid over the picture.
#[derive(Clone, Debug, PartialEq)]
pub struct Shape {
    w: usize,
    h: usize,
    on: Vec<bool>,
    area: f32,
    middle: [f32; 2],
}

impl Shape {
    fn new(w: usize, h: usize, on: Vec<bool>) -> Self {
        let (mut n, mut sx, mut sy) = (0u64, 0u64, 0u64);
        for (i, _) in on.iter().enumerate().filter(|(_, o)| **o) {
            n += 1;
            sx += (i % w) as u64;
            sy += (i / w) as u64;
        }
        let k = 1.0 / n.max(1) as f32;
        Self { w, h, on, area: n as f32, middle: [sx as f32 * k, sy as f32 * k] }
    }
    pub fn w(&self) -> usize {
        self.w
    }
    pub fn h(&self) -> usize {
        self.h
    }
    pub fn area(&self) -> f32 {
        self.area
    }
    pub fn middle(&self) -> [f32; 2] {
        self.middle
    }
    /// A silhouette on the same grid.
    pub fn drawn(&self, on: impl Fn(i64, i64) -> bool) -> Self {
        Self::new(self.w, self.h, (0..self.on.len()).map(|i| on((i % self.w) as i64, (i / self.w) as i64)).collect())
    }
    pub fn meets(&self, o: &Shape) -> bool {
        self.on.iter().zip(&o.on).any(|(a, b)| *a && *b)
    }
    /// The longest line around it, in the pixels of a `w` × `h` picture.
    pub fn contour(&self, w: usize, h: usize) -> Option<Vec<Vec2>> {
        let m = Matte::new(self.w, self.h, self.on.iter().map(|o| u8::from(*o) * 255).collect())?;
        let line = super::outline(&m, (w as u32, h as u32)).into_iter().max_by_key(Vec::len)?;
        Some(line.into_iter().map(|p| Vec2::new(f64::from(p[0]), f64::from(p[1]))).collect())
    }
    fn is_empty(&self) -> bool {
        self.area < 1.0
    }
    /// Cells across something of this area.
    fn size(&self) -> f32 {
        self.area.sqrt()
    }
    pub fn get(&self, x: i64, y: i64) -> bool {
        x >= 0 && y >= 0 && x < self.w as i64 && y < self.h as i64 && self.on[y as usize * self.w + x as usize]
    }
    fn meets_border(&self) -> bool {
        self.on.iter().enumerate().any(|(i, on)| *on && (i % self.w == 0 || i % self.w == self.w - 1 || i / self.w == 0 || i / self.w == self.h - 1))
    }
    fn moved(&self, by: [f32; 2]) -> Self {
        let (dx, dy) = (by[0].round() as i64, by[1].round() as i64);
        if (dx, dy) == (0, 0) {
            return self.clone();
        }
        let cell = |i: usize| self.get((i % self.w) as i64 - dx, (i / self.w) as i64 - dy);
        Self::new(self.w, self.h, (0..self.on.len()).map(cell).collect())
    }
    /// With `r` more cells all round.
    pub fn grown(&self, r: i64) -> Self {
        let across: Vec<bool> = (0..self.on.len()).map(|i| (-r..=r).any(|d| self.get((i % self.w) as i64 + d, (i / self.w) as i64))).collect();
        let wide = Self { on: across, ..self.clone() };
        let on = (0..self.on.len()).map(|i| (-r..=r).any(|d| wide.get((i % self.w) as i64, (i / self.w) as i64 + d))).collect();
        Self::new(self.w, self.h, on)
    }
    pub fn joined(&self, o: &Shape, with: impl Fn(bool, bool) -> bool) -> Self {
        Self::new(self.w, self.h, self.on.iter().zip(&o.on).map(|(a, b)| with(*a, *b)).collect())
    }
    /// How many cells both cover.
    fn shared(&self, o: &Shape) -> f32 {
        self.on.iter().zip(&o.on).filter(|(a, b)| **a && **b).count() as f32
    }
    /// Intersection over union.
    fn overlap(&self, o: &Shape) -> f32 {
        let both = self.shared(o);
        both / (self.area + o.area - both).max(1.0)
    }
    fn distance(&self, o: &Shape) -> f32 {
        (self.middle[0] - o.middle[0]).hypot(self.middle[1] - o.middle[1])
    }
    /// The silhouette of a matte.
    pub fn of_matte(m: &Matte) -> Self {
        let (w, h) = grid(m.w, m.h);
        let cell = |i: usize| m.px[((i / w) * 2 + 1) * m.h / (2 * h) * m.w + ((i % w) * 2 + 1) * m.w / (2 * w)] > 127;
        Self::new(w, h, (0..w * h).map(cell).collect())
    }
    /// Whether the silhouette covers a place given as fractions of the picture, softly between
    /// cells: 0 (no) to 1 (yes).
    pub fn covers(&self, fx: f32, fy: f32) -> f32 {
        let (x, y) = (fx * self.w as f32 - 0.5, fy * self.h as f32 - 0.5);
        let (x0, y0) = (x.floor(), y.floor());
        let at = |dx: i64, dy: i64| f32::from(u8::from(self.get((x0 as i64 + dx).clamp(0, self.w as i64 - 1), (y0 as i64 + dy).clamp(0, self.h as i64 - 1))));
        let (tx, ty) = (x - x0, y - y0);
        (at(0, 0) * (1.0 - tx) + at(1, 0) * tx) * (1.0 - ty) + (at(0, 1) * (1.0 - tx) + at(1, 1) * tx) * ty
    }
}

/// The grid for a picture of this size.
fn grid(w: usize, h: usize) -> (usize, usize) {
    let long = w.max(h).max(1);
    let n = GRID.min(long);
    ((w * n / long).max(1), (h * n / long).max(1))
}

/// The colours of something: how much of it falls in each of a few colour boxes.
#[derive(Clone, Debug, PartialEq)]
pub struct Look(Vec<f32>);

impl Look {
    fn blank() -> Self {
        Self(vec![0.0; LEVELS * LEVELS * LEVELS])
    }
    /// Count a colour, shared out between the boxes around it.
    fn add(&mut self, c: [u8; 3]) {
        let at = c.map(|v| f32::from(v) / 255.0 * (LEVELS - 1) as f32);
        for corner in 0..8usize {
            let (mut i, mut k) = (0, 1.0);
            for (axis, v) in at.iter().enumerate() {
                let low = v.floor();
                let (step, t) = if corner >> axis & 1 == 1 { (1, v - low) } else { (0, 1.0 - (v - low)) };
                i = i * LEVELS + (low as usize + step).min(LEVELS - 1);
                k *= t;
            }
            self.0[i] += k;
        }
    }
    fn finished(mut self) -> Self {
        let sum: f32 = self.0.iter().sum();
        self.0.iter_mut().for_each(|v| *v /= sum.max(1e-6));
        self
    }
    /// 1 = the same colours in the same amounts, 0 = none in common.
    fn like(&self, o: &Look) -> f32 {
        self.0.iter().zip(&o.0).map(|(a, b)| a.min(*b)).sum()
    }
    fn drift(&mut self, to: &Look, k: f32) {
        self.0.iter_mut().zip(&to.0).for_each(|(a, b)| *a += (b - *a) * k);
    }
}

/// Something the segmenter found.
#[derive(Clone, Debug)]
struct Thing {
    number: u8,
    shape: Shape,
    look: Look,
}

/// The things of one picture.
#[derive(Clone, Debug)]
pub struct Seen {
    things: Vec<Thing>,
    view: Arc<View>,
    /// The time the picture is shown from.
    time: Tick,
}

/// Things smaller than this many cells are specks.
const SPECK: f32 = 6.0;

impl Seen {
    /// A picture nothing was found in.
    pub fn nothing(time: Tick) -> Self {
        Self { things: Vec::new(), view: Arc::new(View::new(Picture { w: 1, h: 1, rgba: &[0; 4] })), time }
    }
    pub fn new(map: &ObjectMap, picture: Picture, time: Tick) -> Self {
        let (w, h) = grid(picture.w, picture.h);
        if !picture.is_sound() || map.label.len() != map.w * map.h || map.label.is_empty() {
            return Self::nothing(time);
        }
        let mut on: Vec<Option<(Vec<bool>, Look)>> = vec![None; 256];
        for i in 0..w * h {
            let (x, y) = ((i % w) * 2 + 1, (i / w) * 2 + 1);
            let n = map.label[y * map.h / (2 * h) * map.w + x * map.w / (2 * w)];
            if n == 0 {
                continue;
            }
            let (cells, look) = on[usize::from(n)].get_or_insert_with(|| (vec![false; w * h], Look::blank()));
            cells[i] = true;
            let p = (y * picture.h / (2 * h) * picture.w + x * picture.w / (2 * w)) * 4;
            look.add([picture.rgba[p], picture.rgba[p + 1], picture.rgba[p + 2]]);
        }
        let thing = |(n, t): (usize, Option<(Vec<bool>, Look)>)| {
            let (cells, look) = t?;
            Some(Thing { number: n as u8, shape: Shape::new(w, h, cells), look: look.finished() }).filter(|t| t.shape.area >= SPECK)
        };
        Self { things: on.into_iter().enumerate().filter_map(thing).collect(), view: Arc::new(View::new(picture)), time }
    }
}

/// Why a picture should be looked at.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Doubt {
    /// The subject was not found.
    NotFound,
    /// Much of it disappeared at once: something is in front of it.
    Covered,
    /// It was found as one piece with something else.
    Joined,
}

/// What a picture says about the subject.
#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    /// The things that are the subject (none: it was not found).
    pub numbers: Vec<u8>,
    /// Which part of them, when something else was found with it.
    pub within: Option<Arc<Within>>,
    pub doubt: Option<Doubt>,
}

impl Step {
    fn lost() -> Self {
        Self { numbers: Vec::new(), within: None, doubt: Some(Doubt::NotFound) }
    }
}

/// Another thing in the picture, that is not the subject.
#[derive(Clone, Debug)]
struct Rival {
    shape: Shape,
    speed: [f32; 2],
    /// Part cells it should have moved by and has not.
    owed: [f32; 2],
    /// Pictures since it was seen.
    unseen: u32,
    /// How it looked by itself, while it can be followed from there.
    key: Option<Layer>,
    /// It was followed on to the latest picture by its features.
    carried: bool,
}

impl Rival {
    fn new(shape: &Shape, seen: &Seen) -> Self {
        let key = Some(Layer::new(seen.view.clone(), shape.clone(), seen.time));
        Self { shape: shape.clone(), speed: [0.0; 2], owed: [0.0; 2], unseen: 0, key, carried: false }
    }
    /// Whether a good part of it lies in this shape.
    fn is_in(&self, piece: &Shape) -> bool {
        piece.shared(&self.shape.moved(self.speed)) > 0.3 * self.shape.area
    }
}

/// Pictures another thing is remembered for after it was last seen.
const REMEMBER: u32 = 60;
/// Growth from one picture to the next that no moving thing shows by itself.
const JOINED: f32 = 1.35;
/// Pictures an outline is carried along for before it is taken anew.
const RENEW: u32 = 6;
/// Pictures after which a subject that was lost may come back anywhere.
const ANYWHERE: u32 = 12;

/// Follows one subject.
#[derive(Clone, Debug)]
pub struct Follower {
    /// Where it was last seen.
    last: Shape,
    speed: [f32; 2],
    look: Look,
    /// Its size when nothing covered it.
    full: f32,
    /// Pictures since it was seen.
    lost: u32,
    /// Pictures since much of it was suddenly covered.
    covered: u32,
    /// It was found as one piece with something else in the last picture.
    together: bool,
    rivals: Vec<Rival>,
    /// The last picture in which it was seen by itself, carried along since.
    key: Layer,
    /// Pictures it was carried along for.
    joined: u32,
    /// The picture before.
    view: Arc<View>,
}

impl Follower {
    fn at(seen: &Seen, shape: Shape, look: Look, own: &[u8]) -> Self {
        let rivals = seen.things.iter().filter(|t| !own.contains(&t.number)).map(|t| Rival::new(&t.shape, seen)).collect();
        let key = Layer::new(seen.view.clone(), shape.clone(), seen.time);
        Self { full: shape.area, last: shape, speed: [0.0; 2], look, lost: 0, covered: 0, together: false, rivals, key, joined: 0, view: seen.view.clone() }
    }
    /// Start at the thing with this number.
    pub fn start(seen: &Seen, number: u8) -> Option<Self> {
        let t = seen.things.iter().find(|t| t.number == number)?;
        Some(Self::at(seen, t.shape.clone(), t.look.clone(), &[number]))
    }
    /// Go on from a picture that was analysed before, whose matte is `matte`.
    pub fn resume(seen: &Seen, matte: &Matte) -> Option<Self> {
        let was = Shape::of_matte(matte);
        let own: Vec<&Thing> = seen.things.iter().filter(|t| t.shape.area > 0.0 && t.shape.shared(&was) / t.shape.area >= 0.5).collect();
        let main = own.iter().max_by(|a, b| a.shape.area.total_cmp(&b.shape.area))?;
        let numbers: Vec<u8> = own.iter().map(|t| t.number).collect();
        (!was.is_empty()).then(|| Self::at(seen, was, main.look.clone(), &numbers))
    }

    /// Whether the subject is where `matte` has it.
    pub fn agrees(&self, matte: &Matte) -> bool {
        self.lost == 0 && Shape::of_matte(matte).overlap(&self.last) > 0.8
    }

    /// The next picture.
    pub fn step(&mut self, seen: &Seen) -> Step {
        let guess = if self.lost == 0 { self.last.moved(self.speed) } else { self.last.clone() };
        let others = self.others(seen, &guess);
        let step = if self.lost > 0 { self.find_again(seen, &others) } else { self.go_on(seen, &others, &guess) };
        self.note_others(seen, &others, &step);
        self.view = seen.view.clone();
        step
    }

    /// Which rival each thing is, if any.
    fn others(&self, seen: &Seen, guess: &Shape) -> Vec<Option<usize>> {
        let fits = |t: &Thing, r: &Rival| {
            let there = t.shape.overlap(&r.shape.moved(r.speed)).max(t.shape.overlap(&r.shape));
            let size = t.shape.area / r.shape.area.max(1.0);
            let near = r.unseen == 0 && t.shape.distance(&r.shape) < 0.5 * r.shape.size();
            ((there > 0.3 || near) && (0.5..JOINED).contains(&size)).then_some(there)
        };
        let owner = |t: &Thing| {
            let best = self.rivals.iter().enumerate().filter_map(|(i, r)| Some((i, fits(t, r)?))).max_by(|a, b| a.1.total_cmp(&b.1))?;
            (best.1 >= t.shape.overlap(guess)).then_some(best.0)
        };
        seen.things.iter().map(owner).collect()
    }

    fn go_on(&mut self, seen: &Seen, others: &[Option<usize>], guess: &Shape) -> Step {
        let free = || seen.things.iter().zip(others).filter(|(_, o)| o.is_none()).map(|(t, _)| t);
        let main = free().filter(|t| t.shape.shared(guess) > 0.0).max_by(|a, b| a.shape.shared(guess).total_cmp(&b.shape.shared(guess)));
        let Some(main) = main else { return self.leap(free(), guess, seen) };
        // pieces of it that were found as things of their own
        let own: Vec<&Thing> = free().filter(|t| t.number == main.number || t.shape.shared(guess) >= 0.7 * t.shape.area).collect();
        let numbers: Vec<u8> = own.iter().map(|t| t.number).collect();
        let now = own.iter().fold(None, |a: Option<Shape>, t| Some(a.map_or_else(|| t.shape.clone(), |a| a.joined(&t.shape, |a, b| a || b))));
        let now = now.unwrap_or_else(|| main.shape.clone());
        let (grown, there) = (now.area / guess.area.max(1.0), now.shared(guess) / guess.area.max(1.0));
        let alike = main.look.like(&self.look);
        let beyond = now.joined(&guess.grown(2), |a, b| a && !b).area;
        let inside: Vec<usize> = (0..self.rivals.len()).filter(|i| !others.contains(&Some(*i)) && self.rivals[*i].is_in(&now)).collect();
        let look_closer = there > 0.3 && (self.together || !inside.is_empty() || beyond > 0.04 * guess.area);
        if look_closer && let Some(step) = self.keep_apart(seen, &numbers, &now, &inside) {
            return step;
        }
        let edge = now.meets_border() && now.shared(guess) >= 0.7 * now.area.min(guess.area);
        if now.overlap(guess) >= 0.5 || edge {
            if alike < 0.4 {
                return self.lose();
            }
            self.covered = 0;
            self.accept(now, Some(&main.look), seen);
            return Step { numbers, within: None, doubt: None };
        }
        if grown < 0.6 && now.shared(guess) >= 0.7 * now.area && !now.meets_border() {
            // most of it went at once: it is still there behind something, so its place is kept
            self.covered += 1;
            if !look_closer {
                self.key.advance(&self.view, &seen.view, &now, self.speed);
            }
            if alike < 0.3 {
                return self.lose();
            }
            if self.covered > ANYWHERE {
                self.last = now;
                self.speed = [0.0; 2];
            }
            return Step { numbers, within: None, doubt: Some(Doubt::Covered) };
        }
        self.leap(free(), guess, seen)
    }

    /// The piece `now` may be more than the subject: other things were found with it. Carries what
    /// is known of each on to this picture; `None` when it is the subject alone after all.
    fn keep_apart(&mut self, seen: &Seen, numbers: &[u8], now: &Shape, inside: &[usize]) -> Option<Step> {
        self.key.advance(&self.view, &seen.view, &self.last, self.speed);
        for i in inside {
            let r = &mut self.rivals[*i];
            if let Some(key) = &mut r.key {
                key.advance(&self.view, &seen.view, &r.shape, r.speed);
                r.shape = key.shape_now();
                r.carried = true;
            }
        }
        let own = self.key.shape_now();
        // of its own shape and size, wherever the features say it went (a plain thing has few)
        let there = own.moved([now.middle[0] - own.middle[0], now.middle[1] - own.middle[1]]);
        if there.overlap(now) > 0.95 {
            return None;
        }
        // where something that is seen by itself was in front a moment ago, more of the subject shows
        let mut beyond = now.joined(&own.grown(1), |a, b| a && !b);
        for r in self.rivals.iter().enumerate().filter(|(i, r)| r.unseen == 0 && !inside.contains(i)).map(|(_, r)| r) {
            beyond = beyond.joined(&r.shape.grown(1), |a, b| a && !b);
        }
        let known = inside.iter().fold(None, |a: Option<Shape>, i| {
            let s = self.rivals[*i].shape.grown(1);
            Some(match a {
                Some(a) => a.joined(&s, |a, b| a || b),
                None => s,
            })
        });
        // what the piece has beyond the subject is not the subject when it was there before, and
        // was not it: a known thing, or a place that looks as it did
        let foreign = beyond.drawn(|x, y| beyond.get(x, y) && (known.as_ref().is_some_and(|k| k.get(x, y)) || seen.view.same_at(&self.view, now, x, y)));
        let much = beyond.area > (JOINED - 1.0) * own.area && !own.meets_border();
        if foreign.area <= 0.03 * own.area && !much {
            self.together = false;
            return None;
        }
        let others = inside.iter().filter_map(|i| self.rivals[*i].key.as_ref()).collect();
        let Part { within, seen: part, whole } = Joined { own: &self.key, others, before: &self.view, now: &seen.view, piece: now, foreign: &foreign }.part();
        self.together = true;
        self.covered = 0;
        if part.area < 0.05 * self.full {
            return Some(self.lose());
        }
        let moved = [part.middle[0] - self.last.middle[0], part.middle[1] - self.last.middle[1]];
        self.speed = std::array::from_fn(|k| self.speed[k] * 0.4 + moved[k] * 0.6);
        self.last = part;
        self.joined += 1;
        // An outline carried too far no longer fits a thing that turns: begin again from what was
        // cut out here, which has the piece's own edge wherever that is the subject's.
        if whole && self.joined >= RENEW {
            self.key = Layer::new(seen.view.clone(), self.last.clone(), seen.time);
            self.joined = 0;
        }
        Some(Step { numbers: numbers.to_vec(), within: Some(Arc::new(within)), doubt: Some(Doubt::Joined) })
    }

    /// It moved further than its own size: only something of its size and colours nearby will do,
    /// and only if there is one of them.
    fn leap<'a>(&mut self, free: impl Iterator<Item = &'a Thing>, guess: &Shape, seen: &Seen) -> Step {
        let reach = 1.5 * guess.size();
        let fits =
            |t: &&Thing| t.shape.distance(guess) <= reach && (0.6..1.6).contains(&(t.shape.area / guess.area.max(1.0))) && t.look.like(&self.look) >= 0.7;
        let mut found = free.filter(fits);
        match (found.next(), found.next()) {
            (Some(t), None) => {
                self.accept(t.shape.clone(), Some(&t.look), seen);
                Step { numbers: vec![t.number], within: None, doubt: None }
            }
            _ => self.lose(),
        }
    }

    fn lose(&mut self) -> Step {
        self.lost += 1;
        self.together = false;
        self.speed = [0.0; 2];
        Step::lost()
    }

    fn find_again(&mut self, seen: &Seen, others: &[Option<usize>]) -> Step {
        let reach = self.last.size() * (1.0 + 0.25 * self.lost as f32);
        let mut best: Option<(&Thing, f32)> = None;
        let mut second = 0.0f32;
        for (t, _) in seen.things.iter().zip(others).filter(|(_, o)| o.is_none()) {
            let near = self.lost > ANYWHERE || t.shape.distance(&self.last) <= reach;
            let alike = t.look.like(&self.look);
            if !near || alike < 0.7 || !(0.3..2.0).contains(&(t.shape.area / self.full.max(1.0))) {
                continue;
            }
            if best.is_none_or(|b| alike > b.1) {
                second = best.map_or(second, |b| b.1);
                best = Some((t, alike));
            } else {
                second = second.max(alike);
            }
        }
        match best {
            Some((t, alike)) if alike - second > 0.08 => {
                self.accept(t.shape.clone(), None, seen);
                self.speed = [0.0; 2];
                Step { numbers: vec![t.number], within: None, doubt: None }
            }
            _ => self.lose(),
        }
    }

    fn accept(&mut self, now: Shape, look: Option<&Look>, seen: &Seen) {
        self.key = Layer::new(seen.view.clone(), now.clone(), seen.time);
        self.joined = 0;
        self.together = false;
        if self.lost == 0 {
            let moved = [now.middle[0] - self.last.middle[0], now.middle[1] - self.last.middle[1]];
            self.speed = std::array::from_fn(|k| self.speed[k] * 0.4 + moved[k] * 0.6);
        }
        self.lost = 0;
        // it may grow as it comes closer; a smaller size may only mean that it is partly hidden
        self.full = if now.area > self.full { now.area } else { self.full * 0.99 + now.area * 0.01 };
        if let Some(l) = look {
            self.look.drift(l, 0.1);
        }
        self.last = now;
    }

    /// Follow the other things along.
    fn note_others(&mut self, seen: &Seen, others: &[Option<usize>], step: &Step) {
        for r in &mut self.rivals {
            r.unseen += 1;
        }
        for (t, owner) in seen.things.iter().zip(others).filter(|(t, _)| !step.numbers.contains(&t.number)) {
            match owner.and_then(|i| self.rivals.get_mut(i)) {
                Some(r) => {
                    let moved = [t.shape.middle[0] - r.shape.middle[0], t.shape.middle[1] - r.shape.middle[1]];
                    r.speed = if r.unseen > 1 { [0.0; 2] } else { std::array::from_fn(|k| r.speed[k] * 0.4 + moved[k] * 0.6) };
                    r.shape = t.shape.clone();
                    r.unseen = 0;
                    r.owed = [0.0; 2];
                    r.key = Some(Layer::new(seen.view.clone(), t.shape.clone(), seen.time));
                }
                // something new: not the subject while that is in sight, nor if it looks different
                None if step.doubt.is_none() || t.look.like(&self.look) < 0.5 => {
                    self.rivals.push(Rival::new(&t.shape, seen));
                }
                None => {}
            }
        }
        self.rivals.retain(|r| r.unseen < REMEMBER);
        // one that is not seen by itself goes on as it was going, for a while
        for r in self.rivals.iter_mut().filter(|r| r.unseen > 0) {
            if std::mem::take(&mut r.carried) {
                r.unseen = 1;
                continue;
            }
            // not followed by its features from here on, so what it looked like cannot be placed
            r.key = None;
            if r.unseen > ANYWHERE {
                continue;
            }
            let by: [f32; 2] = std::array::from_fn(|k| r.speed[k] + r.owed[k]);
            r.owed = by.map(|v| v - v.round());
            r.shape = r.shape.moved(by.map(f32::round));
        }
    }
}
