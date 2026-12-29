//! The clip on the device's screen: where each point of the screen reads the picture, and a filter
//! that keeps small text readable at any angle.

use std::borrow::Cow;

use rayon::prelude::*;

use super::math::rounded_rect;
use crate::image::Image;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fit {
    /// The whole picture, bars where the shapes differ.
    Contain,
    /// Fills the screen, cutting off what does not fit.
    Cover,
    Stretch,
}

/// How the clip is laid out on the screen (all fractions, not percent).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Content {
    pub fit: Fit,
    /// Quarter turns clockwise.
    pub turns: u32,
    pub mirror: bool,
    pub scale: f32,
    /// Shift in screen widths and heights, right and down.
    pub offset: [f32; 2],
    /// Cut from the left, top, right and bottom.
    pub crop: [f32; 4],
}

/// The placed picture: screen points to picture texels.
#[derive(Clone, Copy, Debug)]
pub struct Mapping {
    /// Texel = `m · (x, y) + t` for a screen point relative to the screen's middle, x right, y up.
    pub m: [[f32; 2]; 2],
    pub t: [f32; 2],
    /// The cropped picture's middle and half size on the screen, in screen units.
    centre: [f32; 2],
    half: [f32; 2],
}

/// The cropped picture's middle and size in texels. Opposite crops that meet leave one texel.
fn cropped(img: (usize, usize), crop: [f32; 4]) -> ([f32; 2], [f32; 2]) {
    let (w, h) = (img.0 as f32, img.1 as f32);
    let span = |a: f32, b: f32, n: f32| {
        let (lo, hi) = (a.clamp(0.0, 1.0) * n, n - b.clamp(0.0, 1.0) * n);
        let mid = ((lo + hi) * 0.5).clamp(0.5, (n - 0.5).max(0.5));
        (mid, (hi - lo).max(1.0).min(n))
    };
    let ((cx, cw), (cy, ch)) = (span(crop[0], crop[2], w), span(crop[1], crop[3], h));
    ([cx, cy], [cw, ch])
}

/// Aspect of the cropped, turned picture as it is displayed (`par`: width of its pixels over
/// their height).
pub fn display_aspect(img: (usize, usize), par: f32, c: &Content) -> f32 {
    let (_, size) = cropped(img, c.crop);
    let a = size[0] * par / size[1];
    if c.turns % 2 == 1 { 1.0 / a } else { a }
}

impl Mapping {
    pub fn new(img: (usize, usize), par: f32, screen: [f32; 2], c: &Content) -> Mapping {
        let (mid, size) = cropped(img, c.crop);
        let shown = [size[0] * par, size[1]];
        let turned = if c.turns % 2 == 1 { [shown[1], shown[0]] } else { shown };
        let (kx, ky) = (2.0 * screen[0] / turned[0], 2.0 * screen[1] / turned[1]);
        // screen units per display unit of the picture, across and down the screen
        let (kx, ky) = match c.fit {
            Fit::Contain => (kx.min(ky), kx.min(ky)),
            Fit::Cover => (kx.max(ky), kx.max(ky)),
            Fit::Stretch => (kx, ky),
        };
        let (kx, ky) = (kx * c.scale, ky * c.scale);
        let centre = [c.offset[0] * 2.0 * screen[0], -c.offset[1] * 2.0 * screen[1]];
        // screen (x right, y up) → turned picture (x right, y down) → picture before its turn
        let back = match c.turns % 4 {
            0 => [[1.0, 0.0], [0.0, 1.0]],
            1 => [[0.0, 1.0], [-1.0, 0.0]],
            2 => [[-1.0, 0.0], [0.0, -1.0]],
            _ => [[0.0, -1.0], [1.0, 0.0]],
        };
        let flip = if c.mirror { -1.0 } else { 1.0 };
        let m = [[back[0][0] / kx * flip / par, -back[0][1] / ky * flip / par], [back[1][0] / kx, -back[1][1] / ky]];
        let t = [mid[0] - m[0][0] * centre[0] - m[0][1] * centre[1], mid[1] - m[1][0] * centre[0] - m[1][1] * centre[1]];
        Mapping { m, t, centre, half: [turned[0] * kx * 0.5, turned[1] * ky * 0.5] }
    }

    #[inline]
    pub fn texel(&self, x: f32, y: f32) -> [f32; 2] {
        [self.m[0][0] * x + self.m[0][1] * y + self.t[0], self.m[1][0] * x + self.m[1][1] * y + self.t[1]]
    }
    /// A direction on the screen in texels.
    #[inline]
    pub fn step(&self, d: [f32; 2]) -> [f32; 2] {
        [self.m[0][0] * d[0] + self.m[0][1] * d[1], self.m[1][0] * d[0] + self.m[1][1] * d[1]]
    }
    /// Signed distance to the picture's edge on the screen, negative on the picture.
    #[inline]
    pub fn edge(&self, x: f32, y: f32) -> f32 {
        rounded_rect(x - self.centre[0], y - self.centre[1], self.half, 0.0)
    }
}

/// The picture with the reduced copies its smallest view needs.
pub struct Texture<'a> {
    base: &'a Image,
    mips: Cow<'a, [Image]>,
}

/// Most texels one sample may read, as the product of the footprint's sides in texels.
const MAX_FOOTPRINT: f32 = 4.5;
/// The next reduced copy is read once a pixel spans 1.7 texels, not 2: it still holds more detail
/// than the frame can show, and costs a third of the texels.
const EARLY: f32 = 2.0 / 1.7;

impl<'a> Texture<'a> {
    /// `minify`: the most texels a frame pixel spans anywhere on the screen.
    pub fn new(base: &'a Image, minify: f32) -> Texture<'a> {
        let mut mips: Vec<Image> = Vec::new();
        let levels = if minify.is_finite() { (minify * EARLY).max(1.0).log2().ceil() as usize } else { 12 };
        while mips.len() < levels.min(12) {
            let last = mips.last().unwrap_or(base);
            if last.w.min(last.h) < 4 {
                break;
            }
            let next = halve(last);
            mips.push(next);
        }
        Texture { base, mips: Cow::Owned(mips) }
    }

    /// A picture whose reduced copies were made before, largest first.
    pub fn of(levels: &'a [Image]) -> Option<Texture<'a>> {
        levels.split_first().map(|(base, mips)| Texture { base, mips: Cow::Borrowed(mips) })
    }

    fn level(&self, l: usize) -> &Image {
        l.checked_sub(1).and_then(|i| self.mips.get(i)).unwrap_or(self.base)
    }

    /// The picture over one frame pixel: `at` is its middle in texels, `a` and `b` how far one
    /// pixel right and one pixel down move across the picture.
    ///
    /// The kernel is a quadratic interpolating spline laid out in frame pixels, so a picture shown
    /// at its own size comes through exactly and a smaller one is averaged over just the texels
    /// each pixel covers, which reads crisper than blending mip levels.
    pub fn sample(&self, at: [f32; 2], a: [f32; 2], b: [f32; 2]) -> [f32; 4] {
        let length = |v: [f32; 2]| (v[0] * v[0] + v[1] * v[1]).sqrt();
        let (la, lb) = (length(a), length(b));
        if !(la + lb).is_finite() {
            return [0.0; 4];
        }
        // halve until a pixel's narrow side spans under 1.7 texels and its area is affordable
        let (small, mut l, mut k) = (la.min(lb) * EARLY, 0usize, 1.0f32);
        while (small * k >= 2.0 || (la * k).max(1.0) * (lb * k).max(1.0) > MAX_FOOTPRINT) && l < self.mips.len() {
            (l, k) = (l + 1, k * 0.5);
        }
        let img = self.level(l);
        // never sharper than one texel: a picture shown larger than itself is interpolated
        let grow = |v: [f32; 2], len: f32, other: [f32; 2]| {
            let len = len * k;
            if len >= 1.0 {
                [v[0] * k, v[1] * k]
            } else if len > 1e-6 {
                [v[0] * k / len, v[1] * k / len]
            } else {
                let o = length(other).max(1e-6);
                [-other[1] / o, other[0] / o]
            }
        };
        let (a, b) = (grow(a, la, b), grow(b, lb, a));
        kernel(img, [at[0] * k, at[1] * k], a, b)
    }
}

/// The picture at half its size, each texel the mean of four.
pub(super) fn halve(img: &Image) -> Image {
    let mut out = Image::new((img.w / 2).max(1), (img.h / 2).max(1));
    let (w, src) = (out.w, img.px.as_chunks::<4>().0);
    if out.h * 2 > img.h || w * 2 > img.w {
        return img.downsample2();
    }
    out.px.par_chunks_mut(w * 4).enumerate().for_each(|(y, row)| {
        let line = |y: usize| src.get(y * img.w..y * img.w + w * 2).unwrap_or(&[]).as_chunks::<2>().0;
        for ((o, [a, b]), [c, d]) in row.as_chunks_mut::<4>().0.iter_mut().zip(line(2 * y)).zip(line(2 * y + 1)) {
            for k in 0..4 {
                o[k] = (a[k] + b[k] + c[k] + d[k]) * 0.25;
            }
        }
    });
    out
}

/// Most texels of one row a sample reads.
const LANE: usize = 16;

/// Weighted mean of the texels under the pixel parallelogram `a`, `b` centred on `at`.
fn kernel(img: &Image, at: [f32; 2], a: [f32; 2], b: [f32; 2]) -> [f32; 4] {
    let det = a[0] * b[1] - a[1] * b[0];
    // a footprint folded to a line: read along its longer side only
    let (a, b, det) = if det.abs() < 0.2 { ([1.0, 0.0], [0.0, 1.0], 1.0) } else { (a, b, det) };
    let inv = [[b[1] / det, -b[0] / det], [-a[1] / det, a[0] / det]];
    let reach = |i: usize| (1.5 * (a[i].abs() + b[i].abs())).min(LANE as f32 * 0.5 - 0.5);
    let (rx, ry) = (reach(0), reach(1));
    let (x0, x1) = ((at[0] - rx - 0.5).ceil() as isize, (at[0] + rx - 0.5).floor() as isize);
    let (y0, y1) = ((at[1] - ry - 0.5).ceil() as isize, (at[1] + ry - 0.5).floor() as isize);
    let (mut sum, mut total) = ([0.0f32; 4], 0.0f32);
    let (wmax, hmax) = (img.w as isize - 1, img.h as isize - 1);
    let n = (x1 - x0 + 1).clamp(0, LANE as isize) as usize;
    let texels = img.px.as_chunks::<4>().0;
    let dx = x0 as f32 + 0.5 - at[0];
    for y in y0..=y1 {
        let dy = y as f32 + 0.5 - at[1];
        let from = [inv[0][0] * dx + inv[0][1] * dy, inv[1][0] * dx + inv[1][1] * dy];
        let step = [inv[0][0], inv[1][0]];
        let mut weights = [0.0f32; LANE];
        match weights.first_chunk_mut::<8>().filter(|_| n <= 8) {
            Some(eight) => row_weights(eight, from, step),
            None => row_weights(&mut weights, from, step),
        }
        let row = y.clamp(0, hmax) as usize * img.w;
        let mut add = |w: f32, p: &[f32; 4]| {
            for c in 0..4 {
                sum[c] += p[c] * w;
            }
            total += w;
        };
        if x0 >= 0 && x1 <= wmax {
            let line = texels.get(row + x0 as usize..row + x0 as usize + n).unwrap_or(&[]);
            weights.iter().zip(line).for_each(|(w, p)| add(*w, p));
        } else {
            for (i, w) in weights.iter().take(n).enumerate() {
                if let Some(p) = texels.get(row + (x0 + i as isize).clamp(0, wmax) as usize) {
                    add(*w, p);
                }
            }
        }
    }
    if total.abs() < 1e-6 {
        return img.sample_bilinear_clamped(at[0], at[1]);
    }
    let k = 1.0 / total;
    sum.map(|v| (v * k).max(0.0))
}

/// Weights of a row of texels, each `step` frame pixels after the last. The count is fixed so the
/// loop vectorises, which is most of the cost of a sample.
#[inline]
fn row_weights<const N: usize>(w: &mut [f32; N], from: [f32; 2], step: [f32; 2]) {
    for (i, w) in w.iter_mut().enumerate() {
        let s = i as f32;
        *w = spline(from[0] + step[0] * s) * spline(from[1] + step[1] * s);
    }
}

/// Interpolating quadratic (support ±1.5): 1 at 0, 0 at ±1, a slight negative lobe beyond.
#[inline(always)]
fn spline(x: f32) -> f32 {
    let a = x.abs();
    let near = 1.0 - 2.0 * a * a;
    let far = (a - 1.0) * (a - 1.5);
    let v = if a <= 0.5 { near } else { far };
    if a < 1.5 { v } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAIN: Content = Content { fit: Fit::Contain, turns: 0, mirror: false, scale: 1.0, offset: [0.0; 2], crop: [0.0; 4] };

    fn near(a: [f32; 2], b: [f32; 2]) {
        assert!((a[0] - b[0]).abs() < 1e-2 && (a[1] - b[1]).abs() < 1e-2, "{a:?} vs {b:?}");
    }

    #[test]
    fn the_picture_is_upright_and_unmirrored_and_turns_clockwise() {
        // a 200 × 100 picture on a 2 × 1 screen
        let m = Mapping::new((200, 100), 1.0, [1.0, 0.5], &PLAIN);
        near(m.texel(-1.0, 0.5), [0.0, 0.0]);
        near(m.texel(1.0, 0.5), [200.0, 0.0]);
        near(m.texel(-1.0, -0.5), [0.0, 100.0]);
        // turned a quarter clockwise its top left corner is at the screen's top right
        let r = Mapping::new((200, 100), 1.0, [0.5, 1.0], &Content { turns: 1, ..PLAIN });
        near(r.texel(0.5, 1.0), [0.0, 0.0]);
        near(r.texel(0.5, -1.0), [200.0, 0.0]);
        let u = Mapping::new((200, 100), 1.0, [1.0, 0.5], &Content { turns: 2, ..PLAIN });
        near(u.texel(1.0, -0.5), [0.0, 0.0]);
        let f = Mapping::new((200, 100), 1.0, [1.0, 0.5], &Content { mirror: true, ..PLAIN });
        near(f.texel(1.0, 0.5), [0.0, 0.0]);
    }

    #[test]
    fn fit_and_fill_keep_the_aspect_and_stretch_fills() {
        for (fit, square) in [(Fit::Contain, true), (Fit::Cover, true), (Fit::Stretch, false)] {
            let m = Mapping::new((1600, 900), 1.0, [0.5, 1.0], &Content { fit, ..PLAIN });
            let (sx, sy) = (m.step([1.0, 0.0])[0], -m.step([0.0, 1.0])[1]);
            assert_eq!((sx - sy).abs() < 1e-2, square, "{fit:?}: {sx} {sy}");
            let covers = m.edge(0.5, 1.0) <= 1e-5;
            assert_eq!(covers, fit != Fit::Contain, "{fit:?}");
        }
        // a wide pixel aspect is part of the picture's shape
        let m = Mapping::new((100, 100), 2.0, [1.0, 0.5], &PLAIN);
        assert!(m.edge(0.999, 0.0) < 0.0 && m.edge(0.0, 0.499) < 0.0);
    }

    #[test]
    fn crop_and_offset_move_the_window() {
        let m = Mapping::new((200, 100), 1.0, [1.0, 1.0], &Content { crop: [0.5, 0.0, 0.0, 0.0], ..PLAIN });
        near(m.texel(-1.0, 1.0), [100.0, 0.0]);
        near(m.texel(1.0, -1.0), [200.0, 100.0]);
        let o = Mapping::new((200, 100), 1.0, [1.0, 0.5], &Content { offset: [0.25, 0.0], ..PLAIN });
        near(o.texel(0.5, 0.0), [100.0, 50.0]);
        let all = Mapping::new((200, 100), 1.0, [1.0, 0.5], &Content { crop: [1.0; 4], ..PLAIN });
        assert!(all.texel(0.3, 0.2).iter().all(|v| v.is_finite()));
    }

    #[test]
    fn a_picture_at_its_own_size_is_exact_and_flat_colour_survives_any_view() {
        let mut img = Image::new(16, 16);
        for (i, v) in img.px.iter_mut().enumerate() {
            *v = ((i * 37) % 101) as f32 / 100.0;
        }
        let t = Texture::new(&img, 1.0);
        assert_eq!(t.sample([5.5, 7.5], [1.0, 0.0], [0.0, 1.0]).map(|v| (v * 1e4).round()), img.get(5, 7).map(|v| (v * 1e4).round()));
        let flat = Image::filled(64, 48, [0.2, 0.4, 0.6, 1.0]);
        let t = Texture::new(&flat, 30.0);
        for (a, b) in [([0.1, 0.0], [0.0, 0.1]), ([3.0, 1.0], [-1.0, 9.0]), ([40.0, 0.0], [0.0, 40.0]), ([2.0, 2.0], [2.0, 2.0]), ([0.0; 2], [0.0; 2])] {
            let s = t.sample([20.0, 1.0], a, b);
            assert!((s[1] - 0.4).abs() < 1e-3, "{a:?} {b:?}: {s:?}");
        }
    }
}
