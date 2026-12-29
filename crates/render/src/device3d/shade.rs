//! Colour of a point on a device: body, glass with the screen, keyboard.

use super::camera::Camera;
use super::imported::Paint;
use super::light::{Material, Reach, Rig, Shade, covered, direction};
use super::math::{V3, rounded_rect, smoothstep, v3};
use super::model::{Block, Deck, Front, Kind, Surface};
use super::raster::Prim;
use super::screen::{Mapping, Texture};

/// Everything shading needs to know about the scene.
pub struct Shader<'a> {
    pub cam: Camera,
    pub rig: Rig,
    pub surfaces: &'a [Surface],
    pub blocks: &'a [Block],
    /// The materials [`Kind::Paint`] counts.
    pub paints: &'a [Paint],
    /// Each block's shade in the key light, for the parts big enough to cast one on the others.
    pub shades: Vec<Option<Shade>>,
    /// The part that carries the screen, which also lights what it faces.
    pub screen_part: usize,
    pub body: Material,
    pub bezel: V3,
    pub brightness: f32,
    pub reflection: f32,
    pub texture: Texture<'a>,
    pub mapping: Mapping,
    /// Mean colour of the picture times the brightness.
    pub glow: V3,
    pub floor_y: f32,
    pub floor_reflection: f32,
}

/// A point on a surface, in the surface's own axes.
struct Hit {
    p: V3,
    n: V3,
    /// Change of `p` per frame pixel right and down.
    dx: V3,
    dy: V3,
    /// Spread of the normal within the pixel.
    bend: f32,
    /// Place in the material's picture, and its change per frame pixel right and down.
    uv: [[f32; 2]; 3],
}

/// Coverage of a shape by its signed distance, softened over one pixel. `f` is evaluated a pixel
/// to the right and down only near the edge.
#[inline]
fn cover(h: &Hit, f: impl Fn(f32, f32) -> f32) -> f32 {
    let d = f(h.p.x, h.p.y);
    let span = (h.dx.x.abs() + h.dy.x.abs() + h.dx.y.abs() + h.dy.y.abs()).max(1e-9);
    if d <= -span {
        return 1.0;
    }
    if d >= span {
        return 0.0;
    }
    let (gx, gy) = (f(h.p.x + h.dx.x, h.p.y + h.dx.y) - d, f(h.p.x + h.dy.x, h.p.y + h.dy.y) - d);
    let w = gx.hypot(gy).max(1e-9);
    (0.5 - d / w).clamp(0.0, 1.0)
}

impl Shader<'_> {
    /// Premultiplied colour of `prim` at frame position `(x, y)`.
    pub fn shade(&self, prim: &Prim, x: f32, y: f32) -> [f32; 4] {
        let Some(s) = self.surfaces.get(prim.surface as usize) else { return [0.0; 4] };
        let Some(h) = hit(prim, x, y) else { return [0.0; 4] };
        let world = s.xf.point(h.p);
        // a mirrored surface is seen from the mirrored eye
        let eye = if prim.mirrored { V3 { y: 2.0 * self.floor_y - self.cam.eye.y, ..self.cam.eye } } else { self.cam.eye };
        let v = (eye - world).unit();
        let n = s.xf.dir(h.n);
        let c = match &s.kind {
            Kind::Body => self.body_at(s, &h, world, n, v),
            Kind::Dark => {
                let m = Material { color: V3::splat(0.018), rough: 0.55, metal: 0.0 };
                self.rig.shade(&m, n, v, self.reach(s.part, world, n).0)
            }
            Kind::Lens => self.lens(&h, s, n, v),
            Kind::Front(f) => self.front(f, s, &h, world, n, v),
            Kind::Deck(d) => self.deck(d, s, &h, world, n, v),
            Kind::Paint(i) => self.paint(*i, &h, n, v),
        };
        let a = if prim.mirrored { self.mirrored_alpha(world, v) } else { 1.0 };
        [c.x * a, c.y * a, c.z * a, a]
    }

    /// Strength of the floor's reflection of a point: fades with height, grows towards grazing.
    fn mirrored_alpha(&self, world: V3, v: V3) -> f32 {
        let height = world.y - self.floor_y;
        if height < 0.0 {
            return 0.0;
        }
        let grazing = (1.0 - v.y.abs()).clamp(0.0, 1.0);
        self.floor_reflection * (0.35 + 0.65 * grazing * grazing) * (-height * 2.2).exp()
    }

    /// Light reaching a point past the other parts, and the share of its sky the screen fills.
    fn reach(&self, part: usize, p: V3, n: V3) -> (Reach, f32) {
        let (mut hidden, mut screen, mut key) = (0.0, 0.0, 1.0);
        for (i, (b, shade)) in self.blocks.iter().zip(&self.shades).enumerate() {
            let Some(shade) = shade.as_ref().filter(|_| i != part) else { continue };
            // step off the surface, so a part resting on another is not cut by its middle plane
            key *= shade.reach(p + n * 0.002);
            let c = covered(p, n, b);
            hidden += c;
            if i == self.screen_part && b.xf.point_inv(p).z > 0.0 {
                screen = c;
            }
        }
        (Reach { sky: (1.0 - hidden).max(0.05), key }, screen)
    }

    fn body_at(&self, s: &Surface, h: &Hit, p: V3, n: V3, v: V3) -> V3 {
        let (reach, screen) = self.reach(s.part, p, n);
        // a tight curve inside one pixel shows as a rougher one, which keeps thin edges from
        // sparkling
        let rough = (self.body.rough * self.body.rough + h.bend.min(0.5)).sqrt().min(1.0);
        // where a rounded edge turns away, its last fraction of a pixel would mirror something quite
        // different from its neighbours: lean it back towards the viewer
        let n = if prim_turns(h) { (n + v * (0.24 - n.dot(v)).max(0.0)).unit() } else { n };
        self.rig.shade(&Material { rough, ..self.body }, n, v, reach) + self.lit_by_screen(self.body.color, screen)
    }

    /// A material of the user's own model. Its parts take no light from each other: their boxes, which
    /// is all the shadows know of them, would darken what lies inside one.
    fn paint(&self, i: usize, h: &Hit, n: V3, v: V3) -> V3 {
        let Some(p) = self.paints.get(i) else { return V3::ZERO };
        let mut color = p.color;
        if let Some(t) = Texture::of(&p.levels) {
            let (w, height) = p.levels.first().map_or((1.0, 1.0), |l| (l.w as f32, l.h as f32));
            let turn = |x: f32| if p.tiles { x - x.floor() } else { x };
            let [at, dx, dy] = h.uv;
            let c = t.sample([turn(at[0]) * w, turn(at[1]) * height], [dx[0] * w, dx[1] * height], [dy[0] * w, dy[1] * height]);
            color = v3(c[0], c[1], c[2]).tint(color);
        }
        let rough = (p.rough * p.rough + h.bend.min(0.5)).sqrt().min(1.0);
        // between points the normals of a round shape can lean away from the viewer
        let n = (n + v * (0.05 - n.dot(v)).max(0.0)).unit();
        self.rig.shade(&Material { color, rough, metal: p.metal }, n, v, Reach::OPEN)
    }

    fn lit_by_screen(&self, color: V3, share: f32) -> V3 {
        if share <= 0.0 { V3::ZERO } else { self.glow.tint(color) * (share * 0.7) }
    }

    /// What polished glass adds: its reflection, and how much it holds back of what is under it.
    fn glass(&self, n: V3, v: V3, reach: Reach) -> (V3, f32) {
        let nv = n.dot(v).clamp(0.0, 1.0);
        // coated glass: about a third of the plain glass reflection straight on
        let f = 0.013 + 0.987 * (1.0 - nv).powi(5);
        let r = n * (2.0 * n.dot(v)) - v;
        (self.rig.mirror(r, 0.06, reach) * f, f)
    }

    fn front(&self, f: &Front, s: &Surface, h: &Hit, p: V3, n: V3, v: V3) -> V3 {
        let glass = cover(h, |x, y| rounded_rect(x, y, f.glass, f.glass_r));
        if glass <= 0.0 {
            return self.body_at(s, h, p, n, v);
        }
        let on = cover(h, |x, y| rounded_rect(x, y - f.screen_y, f.screen, f.screen_r));
        // the glass lies open to the room; what stands below it takes no light worth its cost
        let reach = Reach::OPEN;
        let (shine, held) = self.glass(n, v, reach);
        let mut under = V3::ZERO;
        if on < 1.0 {
            under = self.bezel_at(f, h, n, reach) * (1.0 - on) + shine * (1.0 - on);
        }
        if on > 0.0 {
            // the picture is shown as it is; only the glass in front of it takes a share
            let k = self.reflection;
            let lit = self.picture(f, h) * (1.0 - held * k);
            under = under + (lit + V3::splat(0.0015) + shine * k) * on;
        }
        if glass < 1.0 { self.body_at(s, h, p, n, v).lerp(under, glass) } else { under }
    }

    fn bezel_at(&self, f: &Front, h: &Hit, n: V3, reach: Reach) -> V3 {
        let c = self.rig.diffuse(n, reach).tint(self.bezel);
        let Some([x0, y0, r]) = f.camera else { return c };
        let (x, y) = (h.p.x - x0, h.p.y - y0);
        let d = x.hypot(y);
        if d > r * 2.0 {
            return c;
        }
        let ring = cover(h, |x, y| (x - x0).hypot(y - y0) - r);
        let pupil = cover(h, |x, y| (x - x0).hypot(y - y0) - r * 0.45);
        c.lerp(v3(0.004, 0.005, 0.008), ring).lerp(v3(0.012, 0.018, 0.035), pupil)
    }

    /// The clip at a point of the screen, over black.
    fn picture(&self, f: &Front, h: &Hit) -> V3 {
        let (x, y) = (h.p.x, h.p.y - f.screen_y);
        let shown = {
            let flat = Hit { p: v3(x, y, 0.0), bend: 0.0, ..*h };
            cover(&flat, |x, y| self.mapping.edge(x, y))
        };
        if shown <= 0.0 {
            return V3::ZERO;
        }
        let c = self.texture.sample(self.mapping.texel(x, y), self.mapping.step([h.dx.x, h.dx.y]), self.mapping.step([h.dy.x, h.dy.y]));
        v3(c[0], c[1], c[2]) * (shown * self.brightness)
    }

    fn lens(&self, h: &Hit, s: &Surface, n: V3, v: V3) -> V3 {
        let r0 = self.blocks.get(s.part).map_or(0.1, |b| b.half.x);
        let d = h.p.x.hypot(h.p.y) / r0;
        let body = self.rig.shade(&self.body, n, v, Reach::OPEN);
        let disc = |k: f32| cover(h, |x, y| x.hypot(y) - r0 * k);
        let (shine, held) = self.glass(n, v, Reach::OPEN);
        // glass over a dark barrel with one lighter ring
        let ring = (-(d - 0.52) * (d - 0.52) * 900.0).exp() * 0.05;
        let barrel = v3(0.010, 0.012, 0.018).lerp(v3(0.030, 0.045, 0.085), (1.0 - d * 2.6).clamp(0.0, 1.0)) + V3::splat(ring);
        body.lerp(barrel * (1.0 - held) + shine, disc(0.80))
    }

    fn deck(&self, d: &Deck, s: &Surface, h: &Hit, p: V3, n: V3, v: V3) -> V3 {
        let (reach, screen) = self.reach(s.part, p, n);
        let mut c = self.rig.shade(&self.body, n, v, reach) + self.lit_by_screen(self.body.color, screen);
        let [tx, ty, tw, th] = d.trackpad;
        let pad = |x: f32, y: f32| rounded_rect(x - tx, y - ty, [tw, th], 0.022);
        let line = (cover(h, |x, y| pad(x, y) - 0.0022) - cover(h, |x, y| pad(x, y) + 0.0022)).clamp(0.0, 1.0);
        c = c * (1.0 - 0.55 * line);
        let [kx, ky, kw, kh] = d.keyboard;
        let well = cover(h, |x, y| rounded_rect(x - kx, y - ky, [kw + 0.008, kh + 0.008], 0.022));
        if well > 0.0 {
            let keys = self.keys(d, h, s, n, v, reach, screen);
            c = c.lerp(keys, well);
        }
        c
    }

    #[expect(clippy::too_many_arguments, reason = "one point's shading inputs, already worked out by the deck")]
    fn keys(&self, d: &Deck, h: &Hit, s: &Surface, n: V3, v: V3, reach: Reach, screen: f32) -> V3 {
        let floor = Material { color: V3::splat(0.010), rough: 0.7, metal: 0.0 };
        let bed = self.rig.shade(&floor, n, v, Reach { sky: reach.sky * 0.4, key: reach.key * 0.3 });
        let [kx, ky, kw, kh] = d.keyboard;
        let (ux, uy) = (2.0 * kw / KEY_UNITS, 2.0 * kh / key_rows_height());
        let Some(key) = key_at((h.p.x - kx + kw) / ux, (ky + kh - h.p.y) / uy) else { return bed };
        let half = [(key.w * 0.5 * ux - ux * 0.055).max(1e-4), (key.h * 0.5 * uy - uy * 0.055).max(1e-4)];
        let (cx, cy) = (kx - kw + key.x * ux, ky + kh - key.y * uy);
        let r = ux * 0.13;
        let on = cover(h, |x, y| rounded_rect(x - cx, y - cy, half, r));
        // the cap is slightly dished: its rim catches the light
        let (x, y) = (h.p.x - cx, h.p.y - cy);
        let edge = -rounded_rect(x, y, half, r) / (ux * 0.10);
        let tilt = if x.abs() - half[0] > y.abs() - half[1] { v3(x.signum(), 0.0, 0.0) } else { v3(0.0, y.signum(), 0.0) };
        let cap = Material { color: V3::splat(0.020), rough: 0.5, metal: 0.0 };
        let bent = (n + s.xf.dir(tilt) * (0.55 * (1.0 - smoothstep(0.0, 1.0, edge)))).unit();
        let top = self.rig.shade(&cap, bent, v, reach) + self.lit_by_screen(V3::splat(0.05), screen);
        // keys only a pixel or so wide blend into their average
        let far = ((h.dx.len() + h.dy.len()) / ux * 1.4 - 0.5).clamp(0.0, 1.0);
        bed.lerp(top, on + (0.80 - on) * far)
    }
}

/// Whether a hit lies on a curved face.
fn prim_turns(h: &Hit) -> bool {
    h.bend > 0.0
}

/// Where a face is hit by the ray through `(x, y)`.
fn hit(prim: &Prim, x: f32, y: f32) -> Option<Hit> {
    let (x, y) = (f64::from(x), f64::from(y));
    let at = |r: &[f64; 3]| r[0] * x + r[1] * y + r[2];
    let [rs, rt, rq] = &prim.plane;
    let q = at(rq);
    if q.abs() <= 1e-12 || q.is_nan() {
        return None;
    }
    let z = 1.0 / q;
    let (s, t) = (at(rs) * z, at(rt) * z);
    let along = |r: &[f64; 3], k: usize, v: f64| ((r[k] - v * rq[k]) * z) as f32;
    let (sx, sy, tx, ty) = (along(rs, 0, s), along(rs, 1, s), along(rt, 0, t), along(rt, 1, t));
    let (s, t) = (s as f32, t as f32);
    let [o, u, v] = prim.pos;
    let [n0, nu, nv] = prim.nrm;
    let (n, bend) = if prim.flat {
        (n0, 0.0)
    } else {
        // the pixel's middle can lie just off the face
        let (sc, tc) = (s.clamp(0.0, 1.0), t.clamp(0.0, 1.0));
        let (dx, dy) = (nu * sx + nv * tx, nu * sy + nv * ty);
        ((n0 + nu * sc + nv * tc).unit(), (dx.dot(dx) + dy.dot(dy)) * 0.18)
    };
    let [a, b, c] = prim.uv;
    let along = |s: f32, t: f32| [b[0] * s + c[0] * t, b[1] * s + c[1] * t];
    let at = along(s, t);
    let uv = [[a[0] + at[0], a[1] + at[1]], along(sx, tx), along(sy, ty)];
    Some(Hit { p: o + u * s + v * t, n, dx: u * sx + v * tx, dy: u * sy + v * ty, bend, uv })
}

/// Width of the keyboard in key units.
const KEY_UNITS: f32 = 15.0;
/// Height and key widths of each row, from the back: an original, unlettered layout.
const KEY_ROWS: [(f32, &[f32]); 6] = [
    (0.58, &[1.5, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.5]),
    (1.0, &[1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 2.0]),
    (1.0, &[1.5, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.5]),
    (1.0, &[1.8, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 2.2]),
    (1.0, &[2.4, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 2.6]),
    (1.0, &[1.2, 1.2, 1.2, 1.4, 5.0, 1.4, 1.2, 1.2, 1.2]),
];

fn key_rows_height() -> f32 {
    KEY_ROWS.iter().map(|r| r.0).sum()
}

/// A key: its middle and size in key units, from the keyboard's back left corner.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Key {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

fn key_at(x: f32, y: f32) -> Option<Key> {
    let mut top = 0.0;
    for (h, keys) in KEY_ROWS {
        if y < top + h && y >= top {
            let mut left = 0.0;
            for &w in keys {
                if x >= left && x < left + w {
                    return Some(Key { x: left + w * 0.5, y: top + h * 0.5, w, h });
                }
                left += w;
            }
            return None;
        }
        top += h;
    }
    None
}

/// The direction the key light comes from, for callers that draw it.
pub fn key_direction(yaw: f32, pitch: f32) -> [f32; 3] {
    let d = direction(yaw, pitch);
    [d.x, d.y, d.z]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_keyboard_rows_are_full_width() {
        for (_, keys) in KEY_ROWS {
            assert!((keys.iter().sum::<f32>() - KEY_UNITS).abs() < 1e-4, "{keys:?}");
        }
        assert_eq!(key_at(-0.1, 0.2), None);
        assert_eq!(key_at(7.5, 5.2).map(|k| k.w), Some(5.0));
    }
}
