//! Mattes of subject masks: the picture of what was cut out of a clip, frame by frame.
//!
//! A [`SubjectMask`] has no outline. What it covers was worked out once, in the background, and is
//! kept outside the project (the engine's `smart_mask` keeps it in the media cache). The renderer
//! only reads it: whoever holds the mattes of a [`key`] [`publish`]es them, and rendering asks
//! [`find`]. A mask nobody published mattes for, or a picture they do not reach, is **left out**,
//! exactly like a mask whose mode is None, so nothing is cut wrongly; the engine tells the user.
//!
//! The key is made from the project alone, out of the media file's content and the mask's picks,
//! so mattes made for one file are never used for another, whatever happens to the item.
//!
//! Feather, expansion, inversion, opacity and mode mean what they mean for drawn masks. The matte's
//! half-way contour takes the place of the outline: [`Field`] holds the signed distance to it, and
//! [`raster`] puts that through the same falloff as `crate::mask`. Below [`SOFT_EDGE`] pixels of
//! feather the matte's own soft edge (hair, motion blur) is mixed back in, so a mask with neither
//! feather nor expansion is the matte as it was made.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock, PoisonError, RwLock};

use filmcraft_project::mask::SubjectMask;
use filmcraft_project::{EffectInstance, ItemId, ItemKind, Mask, MediaRef, Project, TimeInterpolation};
use filmcraft_time::Tick;
use rayon::prelude::*;

use crate::effects::FxCtx;
use crate::image::Image;
use crate::mask::Raster;
use crate::vfx::ItemEnv;

/// Feather, in clip pixels, from which the falloff alone shapes the edge; also about as many matte
/// pixels as a matte's own edge is soft.
pub const SOFT_EDGE: f64 = 4.0;

/// Part of the key: changes when the same picks would give other mattes.
const MATTE_VERSION: u32 = 1;

/// How much of each pixel belongs to the subject (0 = none, 255 = all), over the whole picture.
#[derive(Debug, Default)]
pub struct Matte {
    pub w: usize,
    pub h: usize,
    pub px: Vec<u8>,
    field: OnceLock<Field>,
}

impl Clone for Matte {
    fn clone(&self) -> Self {
        Self { w: self.w, h: self.h, px: self.px.clone(), field: OnceLock::new() }
    }
}

impl PartialEq for Matte {
    fn eq(&self, o: &Self) -> bool {
        (self.w, self.h, &self.px) == (o.w, o.h, &o.px)
    }
}

impl Matte {
    /// `px` must hold `w` × `h` values.
    pub fn new(w: usize, h: usize, px: Vec<u8>) -> Option<Self> {
        (w > 0 && h > 0 && w.checked_mul(h) == Some(px.len())).then(|| Self { w, h, px, field: OnceLock::new() })
    }
    pub fn empty(w: usize, h: usize) -> Self {
        let (w, h) = (w.max(1), h.max(1));
        Self { w, h, px: vec![0; w * h], field: OnceLock::new() }
    }
    fn at(&self, x: isize, y: isize) -> f32 {
        let (x, y) = (x.clamp(0, self.w as isize - 1) as usize, y.clamp(0, self.h as isize - 1) as usize);
        f32::from(self.px[y * self.w + x])
    }
    /// The value (0..=1) at a position in matte pixels, pixel centres at one half.
    pub fn sample(&self, x: f32, y: f32) -> f32 {
        bilinear(x, y, |x, y| self.at(x, y)) / 255.0
    }
    /// The middle of what is covered, in matte pixels, and how much is covered, in pixels.
    pub fn middle(&self) -> Option<([f32; 2], f32)> {
        let (mut sx, mut sy, mut sum) = (0u64, 0u64, 0u64);
        for (y, row) in self.px.chunks(self.w.max(1)).enumerate() {
            let (mut rx, mut r) = (0u64, 0u64);
            for (x, &p) in row.iter().enumerate() {
                rx += x as u64 * u64::from(p);
                r += u64::from(p);
            }
            sx += rx;
            sy += y as u64 * r;
            sum += r;
        }
        (sum > 0).then_some(([(sx as f64 / sum as f64) as f32 + 0.5, (sy as f64 / sum as f64) as f32 + 0.5], (sum as f64 / 255.0) as f32))
    }
    /// The matte moved by whole and part pixels.
    pub fn moved(&self, dx: f32, dy: f32) -> Matte {
        let mut px = vec![0u8; self.px.len()];
        px.par_chunks_mut(self.w.max(1)).enumerate().for_each(|(y, row)| {
            for (x, o) in row.iter_mut().enumerate() {
                *o = (self.sample(x as f32 + 0.5 - dx, y as f32 + 0.5 - dy) * 255.0 + 0.5) as u8;
            }
        });
        Matte { w: self.w, h: self.h, px, field: OnceLock::new() }
    }
    /// The signed distance to the half-way contour, made when it is first asked for.
    pub fn field(&self) -> &Field {
        if let Some(f) = self.field.get() {
            return f;
        }
        // Made outside the lock: it is made on the thread pool, whose threads take up other work
        // while they wait, and that work may ask for this same field.
        let made = Field::of(self);
        self.field.get_or_init(|| made)
    }
}

fn bilinear(x: f32, y: f32, at: impl Fn(isize, isize) -> f32) -> f32 {
    let (fx, fy) = (x - 0.5, y - 0.5);
    let (x0, y0) = (fx.floor(), fy.floor());
    let (tx, ty) = (fx - x0, fy - y0);
    let (xi, yi) = (x0 as isize, y0 as isize);
    let top = at(xi, yi) + (at(xi + 1, yi) - at(xi, yi)) * tx;
    let low = at(xi, yi + 1) + (at(xi + 1, yi + 1) - at(xi, yi + 1)) * tx;
    top + (low - top) * ty
}

/// Distance from each pixel centre to a matte's half-way contour, in matte pixels: positive inside.
/// The picture's border is no contour, so a subject the frame cuts off is not feathered there.
#[derive(Debug)]
pub struct Field {
    w: usize,
    h: usize,
    d: Vec<f32>,
}

/// Distance where a matte has no contour at all.
const FAR: f32 = 1e6;

impl Field {
    /// Distances to the points where the contour crosses the lines between pixel centres. Those on
    /// the columns and those on the rows are looked at apart: each kind lies on whole lines, so its
    /// nearest point is found exactly, first along the lines and then across them.
    fn of(m: &Matte) -> Self {
        let (w, h) = (m.w, m.h);
        let mut d = on_columns(&m.px, w, h);
        let on_rows = transposed(&on_columns(&transposed(&m.px, w, h), h, w), h, w);
        d.par_chunks_mut(w).zip(on_rows.par_chunks(w)).zip(m.px.par_chunks(w)).enumerate().for_each(|(y, ((out, other), px))| {
            for (x, ((o, &q), &p)) in out.iter_mut().zip(other).zip(px).enumerate() {
                *o = o.min(q).sqrt();
                // Beside the contour the nearest crossing can be further along it than the contour
                // is away: there the slope of the matte says how far it is.
                if *o < 1.0 {
                    let (x, y) = (x as isize, y as isize);
                    let slope = (m.at(x + 1, y) - m.at(x - 1, y)).hypot(m.at(x, y + 1) - m.at(x, y - 1)) * 0.5;
                    *o = o.min((f32::from(p) - 127.5).abs() / slope.max(1.0));
                }
                *o = if p > 127 { *o } else { -*o };
            }
        });
        Self { w, h, d }
    }

    fn at(&self, x: isize, y: isize) -> f32 {
        let (x, y) = (x.clamp(0, self.w as isize - 1) as usize, y.clamp(0, self.h as isize - 1) as usize);
        self.d[y * self.w + x]
    }
    pub fn sample(&self, x: f32, y: f32) -> f32 {
        bilinear(x, y, |x, y| self.at(x, y))
    }
    /// The unit direction towards the inside.
    pub fn inward(&self, x: f32, y: f32) -> (f32, f32) {
        let gx = self.sample(x + 1.0, y) - self.sample(x - 1.0, y);
        let gy = self.sample(x, y + 1.0) - self.sample(x, y - 1.0);
        let l = (gx * gx + gy * gy).sqrt();
        if l > 1e-3 { (gx / l, gy / l) } else { (0.0, 0.0) }
    }
}

/// `px`, `w` wide and `h` high, with its rows and columns exchanged.
fn transposed<T: Copy + Default + Send + Sync>(px: &[T], w: usize, h: usize) -> Vec<T> {
    let mut out = vec![T::default(); px.len()];
    out.par_chunks_mut(h).enumerate().for_each(|(x, column)| {
        for (y, o) in column.iter_mut().enumerate() {
            *o = px[y * w + x];
        }
    });
    out
}

/// For each pixel centre the squared distance to the nearest point where a matte crosses one half
/// between two pixels above each other.
fn on_columns(px: &[u8], w: usize, h: usize) -> Vec<f32> {
    // the crossing between a row and the next, as a row number
    let crossing = |x: usize, y: usize| {
        let (a, b) = (f32::from(px[y * w + x]) - 127.5, f32::from(px[(y + 1) * w + x]) - 127.5);
        ((a > 0.0) != (b > 0.0)).then_some(y as f32 + a / (a - b))
    };
    // how far away the nearest one in the pixel's own column is
    let mut d = vec![FAR; w * h];
    let mut last = vec![-FAR; w];
    for y in 1..h {
        for (x, (last, o)) in last.iter_mut().zip(&mut d[y * w..(y + 1) * w]).enumerate() {
            *last = crossing(x, y - 1).unwrap_or(*last);
            *o = y as f32 - *last;
        }
    }
    let mut next = vec![FAR; w];
    for y in (0..h.saturating_sub(1)).rev() {
        for (x, (next, o)) in next.iter_mut().zip(&mut d[y * w..(y + 1) * w]).enumerate() {
            *next = crossing(x, y).unwrap_or(*next);
            *o = o.min(*next - y as f32);
        }
    }
    d.par_chunks_mut(w).for_each(across);
    d
}

/// From the distances within the columns to the squared ones to any column's crossing: the lower
/// envelope of one parabola a column.
fn across(row: &mut [f32]) {
    // (column, height, where it takes over from the one before)
    let mut hull: Vec<(f32, f32, f32)> = Vec::with_capacity(row.len());
    for (x, d) in row.iter().enumerate().filter(|(_, d)| **d < FAR * 0.5) {
        let (x, f) = (x as f32, d * d);
        let mut from = f32::NEG_INFINITY;
        while let Some(&(qx, qf, qfrom)) = hull.last() {
            // written so that large columns do not cost precision
            from = (x + qx) * 0.5 + (f - qf) / (2.0 * (x - qx));
            if from > qfrom {
                break;
            }
            hull.pop();
            from = f32::NEG_INFINITY;
        }
        hull.push((x, f, from));
    }
    let mut k = 0;
    for (x, o) in row.iter_mut().enumerate() {
        let x = x as f32;
        while hull.get(k + 1).is_some_and(|n| n.2 <= x) {
            k += 1;
        }
        *o = hull.get(k).map_or(FAR * FAR, |&(qx, f, _)| (qx - x) * (qx - x) + f);
    }
}

/// How a mask shapes a matte's edge, in clip pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Edge {
    pub feather: f64,
    pub expansion: f64,
}

/// `matte` stretched over a `w` × `h` working image holding `px_scale` working pixels per clip
/// pixel, with its edge moved and feathered as `edge` says.
pub fn raster(matte: &Matte, edge: Edge, px_scale: f32, w: usize, h: usize) -> Vec<f32> {
    let mut out = vec![0.0f32; w * h];
    if w == 0 || h == 0 {
        return out;
    }
    let (kx, ky) = (matte.w as f32 / w as f32, matte.h as f32 / h as f32);
    let (feather, expansion) = ((edge.feather.max(0.0) as f32) * px_scale, edge.expansion as f32 * px_scale);
    let shaped = (edge.feather / SOFT_EDGE).clamp(0.0, 1.0) as f32;
    let plain = shaped <= 0.0 && expansion == 0.0;
    let field = (!plain).then(|| matte.field());
    // averaging the matte pixels under each working pixel, as the picture itself was reduced
    let (nx, ny) = ((kx.ceil() as usize).clamp(1, 16), (ky.ceil() as usize).clamp(1, 16));
    let own = |x: f32, y: f32| {
        if nx == 1 && ny == 1 {
            return matte.sample(x, y);
        }
        let mut sum = 0.0;
        for j in 0..ny {
            for i in 0..nx {
                sum += matte.sample(x + ((i as f32 + 0.5) / nx as f32 - 0.5) * kx, y + ((j as f32 + 0.5) / ny as f32 - 0.5) * ky);
            }
        }
        sum / (nx * ny) as f32
    };
    out.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        let my = (y as f32 + 0.5) * ky;
        for (x, o) in row.iter_mut().enumerate() {
            let mx = (x as f32 + 0.5) * kx;
            let Some(field) = field else {
                *o = own(mx, my);
                continue;
            };
            let sd = field.sample(mx, my) / kx;
            let soft = if shaped < 1.0 {
                // the matte's own edge, carried along by the expansion
                let (gx, gy) = if expansion == 0.0 { (0.0, 0.0) } else { field.inward(mx, my) };
                own(mx + gx * expansion * kx, my + gy * expansion * ky)
            } else {
                0.0
            };
            *o = soft + (crate::mask::falloff(sd + expansion, feather) - soft) * shaped;
        }
    });
    out
}

// ------------------------------------------------------------------------------------- lookup

/// The mattes of one subject in one media file.
pub trait MatteSource: Send + Sync {
    /// The matte of the picture shown at `media_time`; `None` when that picture was not analysed.
    fn matte(&self, media_time: Tick) -> Option<Arc<Matte>>;
    /// Another value whenever [`Self::matte`] would answer differently.
    fn stamp(&self) -> u64;
}

type Published = RwLock<HashMap<String, Arc<dyn MatteSource>>>;

fn published() -> &'static Published {
    static ALL: OnceLock<Published> = OnceLock::new();
    ALL.get_or_init(Default::default)
}

/// Offer `source` as the mattes of `key`, in place of any before it.
pub fn publish(key: &str, source: Arc<dyn MatteSource>) {
    published().write().unwrap_or_else(PoisonError::into_inner).insert(key.to_string(), source);
}

/// Forget the mattes of `key`: masks that use them are left out until they are published again.
pub fn withdraw(key: &str) {
    published().write().unwrap_or_else(PoisonError::into_inner).remove(key);
}

pub fn find(key: &str) -> Option<Arc<dyn MatteSource>> {
    published().read().unwrap_or_else(PoisonError::into_inner).get(key).cloned()
}

/// What the mattes of `subject` in `item` are kept under; `None` for an item that is not a media
/// file or generator (a nested sequence, a graphic, an adjustment layer).
///
/// It follows the file's content, not its place: relinking to the moved file keeps the mattes,
/// relinking to another file or a change to the file itself does not.
pub fn key(project: &Project, item: ItemId, subject: &SubjectMask) -> Option<String> {
    let (_, m, _) = project.resolve_media(item)?;
    let mut h = crate::preview::Fnv128::new();
    h.json(&("matte", MATTE_VERSION));
    let identity = m.last_read.as_ref().and_then(|r| r.identity).or(m.identity);
    match (&m.media, identity) {
        (MediaRef::File { .. }, Some(id)) => h.json(&("content", id)),
        (media, _) => h.json(&("media", media)),
    }
    h.json(&(m.interpret.frame_rate, m.info.video.as_ref().map(|v| (v.width, v.height))));
    h.json(&("subject", subject));
    Some(h.hex())
}

/// The name under which something found out about an item's media is kept, for `purpose`: like [`key`], it follows the
/// file's content. `None` for an item that is not a media clip with a picture.
pub fn media_key(project: &Project, item: ItemId, purpose: &str) -> Option<String> {
    let ItemKind::Media(m) = &project.item(item)?.kind else { return None };
    m.info.video.as_ref()?;
    let mut h = crate::preview::Fnv128::new();
    h.json(&purpose);
    let identity = m.last_read.as_ref().and_then(|r| r.identity).or(m.identity);
    match (&m.media, identity) {
        (MediaRef::File { .. }, Some(id)) => h.json(&("content", id)),
        (media, _) => h.json(&("media", media)),
    }
    h.json(&m.interpret.frame_rate);
    Some(h.hex())
}

// ------------------------------------------------------------------------------------- in a clip

/// The clip whose picture is being rendered, and how far its effects have been applied.
#[derive(Clone, Copy)]
pub(crate) struct ClipView<'a> {
    pub env: &'a ItemEnv<'a>,
    /// The effect about to be applied; `None`: all of them were (the Opacity masks).
    pub upto: Option<&'a EffectInstance>,
    /// Whether effects that show other frames, or move the picture by an analysis, were applied:
    /// they are not while a frame is rendered for one of them.
    pub temporal: bool,
}

/// Effects that move the picture: a matte has to be moved by them as well.
fn moves_picture(id: &str) -> bool {
    matches!(
        id,
        "transform"
            | "horizontal_flip"
            | "vertical_flip"
            | "offset"
            | "mirror"
            | "replicate"
            | "lens_distortion"
            | "twirl"
            | "twirl_legacy"
            | "wave_warp"
            | "basic_3d"
            | "rotate_3d"
            | "corner_pin"
            | "magnify"
            | "magnify_legacy"
            | "spherize"
            | "turbulent_displace"
            | "warp_stabilizer"
            | "auto_reframe"
            | "auto_align"
            | "camera_shake"
            | "grow"
            | "shrink"
            | "move"
            | "spin"
            | "wiggle"
    )
}

impl<'a> ClipView<'a> {
    pub fn new(env: &'a ItemEnv<'a>) -> Self {
        Self { env, upto: None, temporal: true }
    }
    pub fn before(self, e: &'a EffectInstance) -> Self {
        Self { upto: Some(e), ..self }
    }

    /// Coverage of the subject mask `m` (its edge shaped, before inversion and opacity) on the
    /// `w` × `h` working image, for the picture the clip shows; `None` when it has no matte.
    /// `t`: the media time its feather and expansion are read at.
    pub fn coverage(&self, m: &Mask, t: Tick, px_scale: f32, w: usize, h: usize) -> Option<Raster> {
        let env = self.env;
        let source = find(&key(env.project, env.item.item, m.subject.as_ref()?)?)?;
        let chain: Vec<&EffectInstance> = env
            .item
            .effects
            .iter()
            .take_while(|e| !self.upto.is_some_and(|u| std::ptr::eq(*e, u)))
            .filter(|e| env.opts.effects && e.enabled && e.def().is_some_and(|d| !d.intrinsic) && !filmcraft_project::graphic::is_layer(e))
            .filter(|e| self.temporal || !crate::vfx::is_temporal(&e.effect))
            .collect();
        // on a 3D device the picture is no longer the clip's: its matte cannot be laid over it
        if chain.iter().any(|e| filmcraft_project::effect::device::is_scene(e)) {
            return None;
        }
        // Posterize Time swaps the picture for an earlier one, with the effects before it
        let held = chain.iter().rposition(|e| e.effect == "posterize_time");
        let shown = match held {
            Some(i) => env.t + Tick::from_seconds_f64(crate::vfx::posterize_shift(chain[i], t, (env.t - env.item.start).seconds())),
            None => env.t,
        };
        let edge = Edge { feather: m.feather.f64_at(t), expansion: m.expansion.f64_at(t) };
        let size = std::cell::Cell::new(w);
        let mut cov = self.shown(source.as_ref(), shown, |x| {
            size.set(x.w);
            raster(x, edge, px_scale, w, h)
        })?;
        let then = ItemEnv { t: shown, ..*env };
        for (i, e) in chain.iter().enumerate().filter(|(_, e)| moves_picture(&e.effect)) {
            let early = held.is_some_and(|p| i < p);
            if early && crate::vfx::is_temporal(&e.effect) {
                continue;
            }
            let env = if early { &then } else { env };
            cov = moved_by(cov, e, ClipView { env, upto: Some(e), temporal: self.temporal && !early }, px_scale, w, h);
        }
        Some(Raster { w, px: Arc::new(cov), soft: SOFT_EDGE as f32 * w as f32 / size.get().max(1) as f32 })
    }

    /// The coverage of the picture (or blend of two) the clip shows at timeline `t`.
    fn shown(&self, source: &dyn MatteSource, t: Tick, raster: impl Fn(&Matte) -> Vec<f32>) -> Option<Vec<f32>> {
        let ItemEnv { item, seq, sources, .. } = *self.env;
        let media = sources.source(item.item)?;
        let first = source.matte(crate::video_source_time(item, t, media.info().frame_rate()))?;
        let Some((next, k)) = crate::media_interpolation(item, t, &media, seq.settings.frame_rate) else {
            return Some(raster(&first));
        };
        let second = source.matte(next)?;
        if item.time_interpolation == TimeInterpolation::OpticalFlow {
            return Some(raster(&between(&first, &second, k)));
        }
        let mut cov = raster(&first);
        cov.par_iter_mut().zip(raster(&second).par_iter()).for_each(|(a, b)| *a += (b - *a) * k);
        Some(cov)
    }
}

/// The matte part-way (0..1) from `a` to `b`, the subject moving in a straight line between them.
fn between(a: &Matte, b: &Matte, k: f32) -> Matte {
    let (Some((ma, _)), Some((mb, _))) = (a.middle(), b.middle()) else { return if k < 0.5 { a.clone() } else { b.clone() } };
    let (dx, dy) = (mb[0] - ma[0], mb[1] - ma[1]);
    let mut out = a.moved(dx * k, dy * k);
    let late = b.moved(-dx * (1.0 - k), -dy * (1.0 - k));
    if (a.w, a.h) == (b.w, b.h) {
        out.px.par_iter_mut().zip(late.px.par_iter()).for_each(|(o, &l)| *o = (f32::from(*o) + (f32::from(l) - f32::from(*o)) * k + 0.5) as u8);
    }
    out
}

/// `cov` taken where the effect `e` takes the picture: the effect run on a picture of the coverage.
fn moved_by(cov: Vec<f32>, e: &EffectInstance, view: ClipView, px_scale: f32, w: usize, h: usize) -> Vec<f32> {
    let env = view.env;
    let mut img = Image::new(w, h);
    if img.px.len() != cov.len() * 4 {
        return cov;
    }
    img.px.par_chunks_mut(4).zip(cov.par_iter()).for_each(|(p, &c)| p.copy_from_slice(&[c, c, c, 1.0]));
    let cx = FxCtx {
        t: env.item.effect_time_at(env.t),
        px_scale: px_scale.min(crate::MAX_EFFECT_PX_SCALE),
        mask_scale: px_scale,
        seconds: (env.t - env.item.start).seconds(),
        timecode: env.tc,
        clip_name: &env.item.name,
        project: Some(env.project),
        env: view.temporal.then_some(env as &dyn crate::vfx::FxEnv),
        frame_rate: env.seq.settings.frame_rate.as_f64(),
        working: env.seq.settings.color.working,
    };
    crate::mask::apply_effect_in(&mut img, e, &cx, Some(view));
    // what the effect made see-through has no coverage of its own: the picture is see-through there
    img.px.as_chunks::<4>().0.iter().map(|p| if p[3] > 1e-4 { (p[0] / p[3]).clamp(0.0, 1.0) } else { 0.0 }).collect()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use filmcraft_geom::Vec2;
    use filmcraft_media::generators::GeneratorSource;
    use filmcraft_media::{Generator, MediaInfo};
    use filmcraft_project::{ItemKind, Label, MaskMode, MaskPath, MediaClip, ParamValue, SequenceSettings, SubjectKind, SubjectPick, TrackKind, find_effect};
    use filmcraft_time::{FrameRate, TimeRange};

    use super::*;
    use crate::{RenderOptions, SourceMap, render_sequence};

    const W: usize = 320;
    const H: usize = 180;

    fn secs(s: f64) -> Tick {
        Tick::from_seconds_f64(s)
    }

    fn disc(cx: f32, cy: f32, r: f32) -> Matte {
        let v = |i: usize| (r + 0.5 - ((i % W) as f32 + 0.5 - cx).hypot((i / W) as f32 + 0.5 - cy)).clamp(0.0, 1.0);
        Matte::new(W, H, (0..W * H).map(|i| (v(i) * 255.0 + 0.5) as u8).collect()).unwrap()
    }

    /// The distances are those to the disc's own outline, near and far, on every side.
    #[test]
    fn distances_are_right_in_every_direction() {
        for (cx, cy, r) in [(150.0, 95.0, 50.0), (163.3, 90.7, 31.6)] {
            let m = disc(cx, cy, r);
            for (i, d) in m.field().d.iter().enumerate() {
                let want = r - ((i % W) as f32 + 0.5 - cx).hypot((i / W) as f32 + 0.5 - cy);
                // beside the edge the nearest point where it crosses the grid can be a little along it
                let close = if want.abs() < 1.5 { 0.3 } else { 0.12 };
                assert!((d - want).abs() < close, "{d} instead of {want} at {},{}", i % W, i / W);
            }
        }
        // nothing to be near to
        assert!(Matte::empty(W, H).field().d.iter().all(|d| *d <= -FAR));
    }

    /// The same feather and expansion do the same to a subject as to a drawn mask of its shape, at
    /// full size and in a reduced preview.
    #[test]
    fn feather_and_expansion_match_a_drawn_mask_of_the_same_shape() {
        let matte = disc(150.0, 95.0, 50.0);
        for (feather, expansion) in [(0.0, 0.0), (30.0, 0.0), (0.0, 12.0), (0.0, -15.0), (8.0, 9.0), (50.0, -20.0)] {
            let mut drawn = Mask::new("m", MaskPath::ellipse(Vec2::new(150.0, 95.0), Vec2::new(50.0, 50.0)));
            drawn.feather.value = ParamValue::Float(feather);
            drawn.expansion.value = ParamValue::Float(expansion);
            for scale in [1.0f32, 0.5] {
                let (w, h) = ((W as f32 * scale) as usize, (H as f32 * scale) as usize);
                let want = crate::mask::effect_coverage(&[drawn.clone()], Tick(0), scale, w, h).unwrap();
                let got = raster(&matte, Edge { feather, expansion }, scale, w, h);
                let worst = want.iter().zip(&got).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
                // An edge one pixel wide, moved by part of a pixel, is read between pixels, which alone
                // changes it by up to 0.25. Its place may not change.
                let mean = want.iter().zip(&got).map(|(a, b)| f64::from(a - b)).sum::<f64>() / f64::from(150.0 * scale);
                assert!(worst < 0.25 && mean.abs() < 0.1, "feather {feather}, expansion {expansion} at {scale}: off by {worst}, {mean} on average");
                if feather >= 8.0 {
                    let most = if feather >= 30.0 { 0.012 } else { 0.03 };
                    assert!(worst < most, "feather {feather}, expansion {expansion} at {scale}: off by {worst}");
                }
            }
        }
    }

    #[test]
    fn the_border_of_the_picture_is_not_an_edge() {
        // a subject the frame cuts off: pulling its edge in leaves the border alone
        let m = raster(&disc(0.0, 90.0, 60.0), Edge { feather: 20.0, expansion: -10.0 }, 1.0, W, H);
        assert!(m[90 * W] > 0.999, "{}", m[90 * W]);
        assert!(m[90 * W + 59] < 0.1);
        // nothing at all, and everything, stay what they are
        let edge = Edge { feather: 9.0, expansion: 4.0 };
        assert!(raster(&Matte::empty(W, H), edge, 1.0, W, H).iter().all(|v| *v == 0.0));
        assert!(raster(&Matte::new(W, H, vec![255; W * H]).unwrap(), edge, 1.0, W, H).iter().all(|v| *v == 1.0));
    }

    struct Fixed(Matte);
    impl MatteSource for Fixed {
        fn matte(&self, _: Tick) -> Option<Arc<Matte>> {
            Some(Arc::new(self.0.clone()))
        }
        fn stamp(&self) -> u64 {
            1
        }
    }

    /// A white clip whose subject is a disc left of the middle, on Opacity.
    fn cut_out(n: f64) -> (Project, ItemId, SourceMap) {
        let mut p = Project::new("matte");
        let media = Generator::ColorMatte { color: [1.0; 4] };
        let source: filmcraft_media::SharedSource = Arc::new(GeneratorSource::new(media.clone(), W as u32, H as u32, FrameRate::new(25, 1), secs(4.0)));
        let info: MediaInfo = source.info().clone();
        let clip = MediaClip {
            media: MediaRef::Generator(media),
            info,
            interpret: Default::default(),
            mark_in: None,
            mark_out: None,
            markers: vec![],
            offline: false,
            proxy: None,
            proxy_made_from: None,
            identity: None,
            last_read: None,
        };
        let item = p.add_item("white", Label::Iris, ItemKind::Media(Box::new(clip)), None);
        let rate = FrameRate::new(25, 1);
        let seq = p.new_sequence("Seq", SequenceSettings { width: W as u32, height: H as u32, frame_rate: rate, ..Default::default() }, 1, 0, None);
        let mut it = p.make_track_item(item, TrackKind::Video, Tick::ZERO, TimeRange::new(Tick::ZERO, secs(4.0)), rate).unwrap();
        for e in &mut it.effects {
            filmcraft_project::resolve_auto_points(e, (W as u32, H as u32), (W as u32, H as u32));
        }
        let subject = SubjectMask { kind: SubjectKind::Object, picks: vec![SubjectPick { time: Tick(0), at: Vec2::new(n, 1.0) }] };
        publish(&key(&p, item, &subject).unwrap(), Arc::new(Fixed(disc(90.0, 80.0, 40.0))));
        it.effect_mut("opacity").unwrap().masks.push(Mask::of_subject("Object (1)", subject));
        p.sequence_mut(seq).unwrap().video_tracks[0].items.push(it);
        let mut sources = SourceMap::default();
        sources.0.insert(item, source);
        (p, seq, sources)
    }

    fn middle_of(p: &Project, seq: ItemId, sources: &SourceMap) -> Option<([f32; 2], f32)> {
        let img = render_sequence(p, seq, secs(1.0), RenderOptions::default(), sources);
        let px = img.px.chunks(4).map(|c| (c[0].clamp(0.0, 1.0) * 255.0) as u8).collect();
        Matte::new(img.w, img.h, px)?.middle()
    }

    /// An effect that moves the picture moves the cut-out with it; a drawn mask stays where it was
    /// drawn, as before.
    #[test]
    fn the_cut_out_goes_where_effects_take_the_picture() {
        let (mut p, seq, sources) = cut_out(1.0);
        let (at, area) = middle_of(&p, seq, &sources).unwrap();
        assert!((at[0] - 90.0).hypot(at[1] - 80.0) < 1.0, "{at:?}");
        let with = |p: &mut Project, id: &str, set: &dyn Fn(&mut EffectInstance)| {
            let mut e = find_effect(id).unwrap().instance();
            filmcraft_project::resolve_auto_points(&mut e, (W as u32, H as u32), (W as u32, H as u32));
            set(&mut e);
            let it = &mut p.sequence_mut(seq).unwrap().video_tracks[0].items[0];
            it.effects.retain(|e| e.def().is_some_and(|d| d.intrinsic));
            it.effects.push(e);
        };
        with(&mut p, "horizontal_flip", &|_| {});
        let (flipped, same) = middle_of(&p, seq, &sources).unwrap();
        assert!((flipped[0] - 230.0).abs() < 1.0 && (flipped[1] - 80.0).abs() < 1.0, "{flipped:?}");
        assert!((same - area).abs() < area * 0.02);
        with(&mut p, "transform", &|e| e.param_mut("position").unwrap().value = ParamValue::Vec2(Vec2::new(200.0, 110.0)));
        let (moved, _) = middle_of(&p, seq, &sources).unwrap();
        assert!((moved[0] - 130.0).abs() < 1.5 && (moved[1] - 100.0).abs() < 1.5, "{moved:?}");
        // an effect that only recolours the picture leaves it where it is
        with(&mut p, "brightness_contrast", &|_| {});
        let (still, _) = middle_of(&p, seq, &sources).unwrap();
        assert!((still[0] - 90.0).abs() < 1.0, "{still:?}");
    }

    /// Over a new background the edge has the subject's colour, not that of what was behind it, at
    /// full size and in a reduced preview; and a part thinner than the edge is soft stays.
    #[test]
    fn the_old_background_does_not_stay_in_the_edge() {
        // a dark red disc with a thin stalk in front of white, its edge three pixels soft
        let cover = |i: usize, soft: f32| {
            let (x, y) = ((i % W) as f32 + 0.5, (i / W) as f32 + 0.5);
            let disc = 40.0 - (x - 90.0).hypot(y - 80.0);
            let stalk = 1.5 - (x - 90.0).abs().max(y - 170.0).max(80.0 - y);
            ((disc.max(stalk)) / soft + 0.5).clamp(0.0, 1.0)
        };
        for scale in [1usize, 2] {
            let (w, h) = (W / scale, H / scale);
            let full = |i: usize, soft: f32| {
                let (x, y) = (i % w * scale, i / w * scale);
                (0..scale * scale).map(|k| cover((y + k / scale) * W + x + k % scale, soft)).sum::<f32>() / (scale * scale) as f32
            };
            let red = [0.2f32, 0.01, 0.01];
            let mut img = Image::new(w, h);
            for (i, p) in img.px.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let c = full(i, 1.0);
                *p = [red[0] * c + 1.0 - c, red[1] * c + 1.0 - c, red[2] * c + 1.0 - c, 1.0];
            }
            let px: Vec<f32> = (0..w * h).map(|i| full(i, 3.0)).collect();
            let mut m = crate::mask::prepare_with(&[Mask::of_subject("d", SubjectMask::default())], Tick(0), 1.0, |_| {
                Some(Raster { w, px: Arc::new(px.clone()), soft: SOFT_EDGE as f32 / scale as f32 })
            });
            // the green left in the picture is all white wall
            let left = |img: &Image, rows: std::ops::Range<usize>| {
                let part = w * (rows.start / scale)..w * (rows.end / scale);
                img.px[part.start * 4..part.end * 4].chunks(4).zip(&px[part]).map(|(p, c)| (p[1] - 0.01).max(0.0) * c).sum::<f32>()
            };
            let (disc, stalk) = (0..122, 124..H);
            let mut clean = img.clone();
            crate::mask::clean_edge(&mut clean, &m[0], &px);
            assert!(left(&clean, disc.clone()) < left(&img, disc.clone()) * 0.01, "{} left at 1/{scale}", left(&clean, disc.clone()));
            // the stalk is where it was. At full size it is red; in the reduced picture no pixel is wholly
            // the stalk's, so there it only gets better
            let on = (130 / scale) * w + 90 / scale;
            assert!(px[on] > 0.5 && clean.px[on * 4] > 0.15, "{:?}", &clean.px[on * 4..on * 4 + 4]);
            assert!(
                left(&clean, stalk.clone()) < left(&img, stalk.clone()) * if scale == 1 { 0.01 } else { 1.0 },
                "{} left of the stalk at 1/{scale}",
                left(&clean, stalk.clone())
            );
            // the surroundings shown on purpose, by an expansion, keep their colour
            m[0].expansion = 20.0;
            let mut wide = img.clone();
            crate::mask::clean_edge(&mut wide, &m[0], &px);
            assert_eq!(wide.px, img.px);
        }
    }

    /// Without its mattes a subject mask is left out: the clip is whole, and the masks beside it work.
    #[test]
    fn a_mask_nobody_has_mattes_for_is_left_out() {
        let (mut p, seq, sources) = cut_out(2.0);
        let item = p.sequence(seq).unwrap().video_tracks[0].items[0].item;
        let whole = (W * H) as f32;
        let subject = p.sequence(seq).unwrap().video_tracks[0].items[0].effect("opacity").unwrap().masks[0].subject.clone().unwrap();
        assert!(middle_of(&p, seq, &sources).unwrap().1 < whole * 0.2);
        withdraw(&key(&p, item, &subject).unwrap());
        assert!((middle_of(&p, seq, &sources).unwrap().1 - whole).abs() < whole * 0.01, "the whole clip shows");
        let it = &mut p.sequence_mut(seq).unwrap().video_tracks[0].items[0];
        let mut half = Mask::new("half", MaskPath::rect(0.0, 0.0, W as f64 / 2.0, H as f64));
        half.mode = MaskMode::Intersect;
        half.feather.value = ParamValue::Float(0.0);
        it.effect_mut("opacity").unwrap().masks.push(half);
        assert!((middle_of(&p, seq, &sources).unwrap().1 - whole / 2.0).abs() < whole * 0.01);
    }
}
