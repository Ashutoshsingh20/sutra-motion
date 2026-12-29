//! Keeping a subject apart from something it was found as one piece with.
//!
//! The segmenter sees what stands out from the background, and two things that touch are one thing
//! to it. Then the last picture in which the subject was seen by itself is carried along: the
//! features inside it are tracked from picture to picture, and its outline is moved with them
//! ([`Layer`]). The same is done with the other things that are known. Where a moved outline still
//! has the background beside it, the segmenter's own edge is better and is used; where it borders the
//! other thing, the moved outline is the edge ([`Within::cut`]). Where the two overlap, the one whose
//! colours are there is in front.

use std::sync::Arc;

use filmcraft_geom::{Affine, Vec2};
use filmcraft_project::TrackMethod;
use filmcraft_render::matte::Matte;
use filmcraft_render::track::{Gray, Prepared, fit_robust, matches};
use filmcraft_time::Tick;
use rayon::prelude::*;

use super::follow::Shape;
use super::segment::Picture;

/// Longer side of the pictures that are compared.
const VIEW: usize = 640;
/// Difference in colour levels up to which a place counts as looking the same.
const SAME: f32 = 14.0;
/// Matte pixels (of a picture 1920 wide) between a moved outline and the segmenter's own edge up to
/// which the two are the same edge.
const REACH: f32 = 9.0;

/// A small copy of a picture.
pub struct View {
    pub w: usize,
    pub h: usize,
    rgb: Vec<[u8; 3]>,
    gray: Prepared,
}

impl std::fmt::Debug for View {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "View({}x{})", self.w, self.h)
    }
}

impl View {
    pub fn new(p: Picture) -> Self {
        let step = p.w.max(p.h).div_ceil(VIEW).max(1);
        let (w, h) = ((p.w / step).max(1), (p.h / step).max(1));
        let mut rgba = Vec::with_capacity(w * h * 4);
        let mut rgb = Vec::with_capacity(w * h);
        for y in 0..h {
            for x in 0..w {
                let mut sum = [0u32; 3];
                for dy in 0..step {
                    for dx in 0..step {
                        let i = ((y * step + dy).min(p.h - 1) * p.w + (x * step + dx).min(p.w - 1)) * 4;
                        for (s, v) in sum.iter_mut().zip(&p.rgba[i..i + 3]) {
                            *s += u32::from(*v);
                        }
                    }
                }
                let c = sum.map(|s| (s / (step * step) as u32) as u8);
                rgb.push(c);
                rgba.extend([c[0], c[1], c[2], 255]);
            }
        }
        Self { gray: Prepared::new(Gray::from_rgba8(w, h, &rgba)), w, h, rgb }
    }
    /// Whether a cell of a grid shows what it showed in `before`.
    pub fn same_at(&self, before: &View, grid: &Shape, x: i64, y: i64) -> bool {
        let at = |v: &View| {
            let (px, py) = ((x as usize * 2 + 1) * v.w / (2 * grid.w()), (y as usize * 2 + 1) * v.h / (2 * grid.h()));
            v.rgb.get(py * v.w + px).copied().unwrap_or_default()
        };
        differ(at(self), at(before)) <= SAME
    }
    fn at(&self, x: f64, y: f64) -> Option<[u8; 3]> {
        (x >= 0.0 && y >= 0.0 && x < self.w as f64 && y < self.h as f64).then(|| self.rgb[y as usize * self.w + x as usize])
    }
}

fn differ(a: [u8; 3], b: [u8; 3]) -> f32 {
    (0..3).map(|k| f32::from(a[k].abs_diff(b[k]))).fold(0.0, f32::max)
}

/// Something as it was last seen by itself, and where it has gone since.
#[derive(Clone, Debug)]
pub struct Layer {
    view: Arc<View>,
    shape: Shape,
    /// The picture it was seen in.
    pub time: Tick,
    /// From view pixels of that picture to view pixels of the latest one.
    map: Affine,
}

impl Layer {
    pub fn new(view: Arc<View>, shape: Shape, time: Tick) -> Self {
        Self { view, shape, time, map: Affine::IDENTITY }
    }

    /// Move on by one picture. `seen`: the part of it that was visible in `before`. `drift`: how far
    /// it was moving, in cells, for something without features.
    pub fn advance(&mut self, before: &View, now: &View, seen: &Shape, drift: [f32; 2]) {
        let k = before.w as f64 / seen.w() as f64;
        let fallback = Affine::translate(f64::from(drift[0]) * k, f64::from(drift[1]) * k);
        let step = seen.contour(before.w, before.h).and_then(|region| moved(before, now, &region));
        // a leap that nothing else speaks for is a mistake of the tracker
        let sane = |m: &Affine| {
            let c = seen.middle();
            let c = Vec2::new(f64::from(c[0]) * k, f64::from(c[1]) * k);
            let d = m.apply(c) - c;
            let size = m.determinant().abs().sqrt();
            (0.8..1.25).contains(&size) && d.length() < 0.25 * before.w as f64
        };
        self.map = step.filter(sane).unwrap_or(fallback).then_apply(&self.map);
    }

    /// Its outline where it is now.
    pub fn shape_now(&self) -> Shape {
        let Some(back) = self.map.inverse() else { return self.shape.clone() };
        let (kx, ky) = (self.view.w as f64 / self.shape.w() as f64, self.view.h as f64 / self.shape.h() as f64);
        self.shape.drawn(|x, y| {
            let p = back.apply(Vec2::new((x as f64 + 0.5) * kx, (y as f64 + 0.5) * ky));
            self.shape.covers((p.x / self.view.w as f64) as f32, (p.y / self.view.h as f64) as f32) >= 0.5
        })
    }

    /// How different the picture `now` is from this thing at each view pixel, smoothed; `None`
    /// where the thing is not.
    fn costs(&self, now: &View, grown: &Shape) -> Vec<f32> {
        let Some(back) = self.map.inverse() else { return vec![f32::NAN; now.w * now.h] };
        let mut raw = vec![f32::NAN; now.w * now.h];
        raw.par_chunks_mut(now.w).enumerate().for_each(|(y, row)| {
            for (x, o) in row.iter_mut().enumerate() {
                if grown.covers((x as f32 + 0.5) / now.w as f32, (y as f32 + 0.5) / now.h as f32) < 0.5 {
                    continue;
                }
                let here = now.rgb[y * now.w + x];
                let p = back.apply(Vec2::new(x as f64 + 0.5, y as f64 + 0.5));
                // the best of the places around, for what is a pixel off
                let around = [(0.0, 0.0), (-1.0, 0.0), (1.0, 0.0), (0.0, -1.0), (0.0, 1.0)];
                let best = around.iter().filter_map(|(dx, dy)| Some(differ(here, self.view.at(p.x + dx, p.y + dy)?))).fold(f32::NAN, f32::min);
                *o = best;
            }
        });
        raw
    }
}

/// The movement of the part of the picture inside `region`: turned, scaled and moved, and leaning
/// where enough features say so.
fn moved(before: &View, now: &View, region: &[Vec2]) -> Option<Affine> {
    let (pairs, _) = matches(&before.gray, &now.gray, region);
    let (src, dst): (Vec<Vec2>, Vec<Vec2>) = pairs.iter().copied().unzip();
    let (rough, n) = fit_robust(TrackMethod::PositionScaleRotation, &src, &dst)?;
    if n < 4 {
        return None;
    }
    let own: Vec<(Vec2, Vec2)> = pairs.into_iter().filter(|(a, b)| (rough.apply(*a) - *b).length() < 1.5).collect();
    Some(leaning(&own).unwrap_or(rough))
}

/// The affine map that fits the pairs best, if they are spread enough to say.
fn leaning(pairs: &[(Vec2, Vec2)]) -> Option<Affine> {
    if pairs.len() < 14 {
        return None;
    }
    let n = pairs.len() as f64;
    let mean = |f: &dyn Fn(&(Vec2, Vec2)) -> Vec2| pairs.iter().fold(Vec2::ZERO, |s, p| s + f(p)) * (1.0 / n);
    let (ma, mb) = (mean(&|p| p.0), mean(&|p| p.1));
    let (mut xx, mut xy, mut yy) = (0.0, 0.0, 0.0);
    let (mut ux, mut uy, mut vx, mut vy) = (0.0, 0.0, 0.0, 0.0);
    for (a, b) in pairs {
        let (p, q) = (*a - ma, *b - mb);
        xx += p.x * p.x;
        xy += p.x * p.y;
        yy += p.y * p.y;
        ux += q.x * p.x;
        uy += q.x * p.y;
        vx += q.y * p.x;
        vy += q.y * p.y;
    }
    let det = xx * yy - xy * xy;
    // features along one line say nothing about the other direction
    if det < 0.02 * (xx + yy) * (xx + yy) || xx.min(yy) < 100.0 * n {
        return None;
    }
    let row = |u: f64, v: f64| ((u * yy - v * xy) / det, (v * xx - u * xy) / det);
    let ((a, c), (b, d)) = (row(ux, uy), row(vx, vy));
    let turn = Affine { a, b, c, d, e: 0.0, f: 0.0 };
    let at = turn.apply(ma);
    let near = (a - 1.0).abs().max((d - 1.0).abs()).max(b.abs()).max(c.abs());
    (near < 0.2).then_some(Affine { e: mb.x - at.x, f: mb.y - at.y, ..turn })
}

/// Where in a picture the subject is when the segmenter found it as one piece with something else.
#[derive(Clone, Debug)]
pub struct Within {
    /// The picture whose matte has its outline.
    pub key: Tick,
    /// From fractions of this picture to fractions of that one.
    back: Affine,
    /// Something else is in front here: 0 (no) to 255, over the whole picture.
    front: Matte,
    /// New parts of the subject, that its outline did not have.
    more: Shape,
    /// Where the other things are.
    others: Shape,
}

impl PartialEq for Within {
    fn eq(&self, o: &Self) -> bool {
        (self.key, self.back, &self.front) == (o.key, o.back, &o.front)
    }
}

/// What is known when two things were found as one piece.
pub struct Joined<'a> {
    pub own: &'a Layer,
    pub others: Vec<&'a Layer>,
    pub before: &'a View,
    pub now: &'a View,
    /// The piece.
    pub piece: &'a Shape,
    /// What of the piece is known to be something else.
    pub foreign: &'a Shape,
}

/// The subject's part of a piece.
pub struct Part {
    pub within: Within,
    /// Its visible outline, for following it on.
    pub seen: Shape,
    /// Nothing is in front of it, so that `seen` is all of it.
    pub whole: bool,
}

impl Joined<'_> {
    /// Which part of the piece is the subject's.
    pub fn part(&self) -> Part {
        let own = self.own.shape_now();
        let others: Vec<Shape> = self.others.iter().map(|l| l.shape_now()).collect();
        let front = self.front(&own, &others);
        // What the piece has beyond the outline is new to the subject when nothing known is there
        // and the picture changed: a raised arm. A lot of it at once is something else.
        let known = others.iter().fold(own.grown(1), |a, o| a.joined(&o.grown(1), |a, b| a || b));
        let (cw, ch) = (self.piece.w(), self.piece.h());
        let mut more = self.piece.drawn(|x, y| self.piece.get(x, y) && !known.get(x, y) && !self.now.same_at(self.before, self.piece, x, y));
        if more.area() > 0.08 * own.area() || !more.grown(2).meets(&own) {
            more = more.drawn(|_, _| false);
        }
        let others = others.iter().fold(self.foreign.clone(), |a, o| a.joined(o, |a, b| a || b));
        let covered = own.drawn(|x, y| {
            let (fx, fy) = ((x as f32 + 0.5) / cw as f32, (y as f32 + 0.5) / ch as f32);
            own.get(x, y) && front.sample(fx * front.w as f32, fy * front.h as f32) >= 0.5
        });
        // along the piece's own edge the subject reaches as far as the piece, as in `Within::cut`
        let near = own.grown(1);
        let rim = |x: i64, y: i64| [(1, 0), (-1, 0), (0, 1), (0, -1)].iter().any(|(dx, dy)| !self.piece.get(x + dx, y + dy));
        let seen = own.drawn(|x, y| {
            let own = own.get(x, y) && !covered.get(x, y) || near.get(x, y) && !own.get(x, y) && !others.get(x, y) && rim(x, y);
            self.piece.get(x, y) && (more.get(x, y) || own)
        });
        let (vw, vh) = (self.now.w as f64, self.now.h as f64);
        let back = self.own.map.inverse().unwrap_or(Affine::IDENTITY);
        let (kw, kh) = (self.own.view.w as f64, self.own.view.h as f64);
        let back = Affine::scale(1.0 / kw, 1.0 / kh).then_apply(&back).then_apply(&Affine::scale(vw, vh));
        let whole = covered.area() < 0.01 * own.area();
        Part { within: Within { key: self.own.time, back, front, more, others }, seen, whole }
    }

    /// Where another thing is in front of the subject: where both should be, and the picture looks
    /// like the other one.
    fn front(&self, own: &Shape, others: &[Shape]) -> Matte {
        let (w, h) = (self.now.w, self.now.h);
        let mut out = vec![0u8; w * h];
        let own_costs = self.own.costs(self.now, &own.grown(1));
        for (layer, shape) in self.others.iter().zip(others) {
            if !shape.meets(own) {
                continue;
            }
            let theirs = layer.costs(self.now, &shape.grown(1));
            // above 0 where the other one fits better
            let mut better: Vec<f32> =
                own_costs.iter().zip(&theirs).map(|(a, b)| if a.is_nan() || b.is_nan() { f32::NAN } else { a.min(60.0) - b.min(60.0) }).collect();
            better = blurred(&better, w, h, 3);
            for (o, v) in out.iter_mut().zip(&better).filter(|(_, v)| !v.is_nan()) {
                *o = (*o).max(((v - 3.0) / 6.0 * 255.0 + 127.5).clamp(0.0, 255.0) as u8);
            }
        }
        Matte::new(w, h, out).unwrap_or_else(|| Matte::empty(1, 1))
    }
}

/// The average of the numbers within `r` pixels, leaving out what is not a number.
fn blurred(v: &[f32], w: usize, h: usize, r: usize) -> Vec<f32> {
    let pass = |v: &[(f32, f32)], len: usize, step: usize, i: usize| -> (f32, f32) {
        let at = i / step % len;
        let (lo, hi) = (at.saturating_sub(r), (at + r).min(len - 1));
        (lo..=hi).fold((0.0, 0.0), |s, k| {
            let p = v[i + k * step - at * step];
            (s.0 + p.0, s.1 + p.1)
        })
    };
    let first: Vec<(f32, f32)> = v.iter().map(|v| if v.is_nan() { (0.0, 0.0) } else { (*v, 1.0) }).collect();
    let across: Vec<(f32, f32)> = (0..v.len()).into_par_iter().map(|i| pass(&first, w, 1, i)).collect();
    (0..v.len())
        .into_par_iter()
        .map(|i| {
            let (s, n) = pass(&across, h, w, i);
            if v[i].is_nan() || n < 1.0 { f32::NAN } else { s / n }
        })
        .collect()
}

impl Within {
    /// The subject's part of `piece`, by the outline it has in `key`.
    pub fn cut(&self, piece: &Matte, key: &Matte) -> Matte {
        let mut out = piece.clone();
        let (w, h) = (piece.w as f32, piece.h as f32);
        let reach = REACH * w.max(h) / 1920.0;
        let (own, edge) = (key.field(), piece.field());
        out.px.par_chunks_mut(piece.w).enumerate().for_each(|(y, row)| {
            for (x, p) in row.iter_mut().enumerate().filter(|(_, p)| **p > 0) {
                let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                let (fx, fy) = (px / w, py / h);
                let q = self.back.apply(Vec2::new(f64::from(fx), f64::from(fy)));
                let inside = own.sample(q.x as f32 * key.w as f32, q.y as f32 * key.h as f32);
                let mut k = (inside + 0.5).clamp(0.0, 1.0);
                if k < 1.0 {
                    // between the outline and the piece's own edge there is only a sliver: the
                    // subject reaches as far as the piece does
                    let sliver = edge.sample(px, py).max(0.0) - inside;
                    k = k.max(((reach * 1.5 - sliver) / (reach * 0.5)).clamp(0.0, 1.0) * (1.0 - self.others.covers(fx, fy)));
                }
                k = k.max(self.more.covers(fx, fy));
                k *= 1.0 - self.front.sample(fx * self.front.w as f32, fy * self.front.h as f32);
                *p = (f32::from(*p) * k + 0.5) as u8;
            }
        });
        out
    }
}
