//! The studio: soft boxes and a graded surround, reflected and scattered in closed form.
//!
//! A light is a rectangular soft box far away. Its mirror image in a surface is the rectangle
//! itself, blurred by the surface's roughness; its diffuse light is a wrapped cosine. That gives
//! metal the broad clean highlights of product photography with no sampling noise.

use super::math::{V3, rounded_rect, smoothstep, v3};
use super::model::Block;

/// Light settings, already sanitised (angles in degrees, intensities 1 = 100 %, linear colours).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LightParams {
    pub key_yaw: f32,
    pub key_pitch: f32,
    pub key: V3,
    /// 0 hard … 1 very soft.
    pub key_size: f32,
    pub fill: V3,
    pub rim: V3,
    pub ambient: V3,
    /// What a downward mirror shows: the floor.
    pub ground: V3,
}

#[derive(Clone, Copy, Debug)]
struct SoftBox {
    dir: V3,
    across: V3,
    up: V3,
    /// Half width and height at unit distance.
    half: [f32; 2],
    /// Light on a surface that faces it.
    power: V3,
    /// Brightness of the box itself, seen in a mirror.
    glare: V3,
}

/// Unit vector for a compass angle (0 = towards the viewer, positive = right) and a height.
pub fn direction(yaw_deg: f32, pitch_deg: f32) -> V3 {
    let (sy, cy) = yaw_deg.to_radians().sin_cos();
    let (sp, cp) = pitch_deg.to_radians().sin_cos();
    v3(sy * cp, sp, cy * cp)
}

impl SoftBox {
    fn new(yaw: f32, pitch: f32, half: [f32; 2], power: V3) -> SoftBox {
        let dir = direction(yaw, pitch);
        let across = v3(yaw.to_radians().cos(), 0.0, -yaw.to_radians().sin());
        // brightness = light ÷ apparent size; a small box is brighter, up to a sane limit
        let size = 4.0 * half[0] * half[1] / ((1.0 + half[0] * half[0]) * (1.0 + half[1] * half[1])).sqrt();
        SoftBox { dir, across, up: dir.cross(across), half, power, glare: power * (std::f32::consts::PI / size.max(0.35)) }
    }

    /// Brightness seen along `r` in a surface of this roughness.
    #[inline]
    fn seen(&self, r: V3, rough: f32) -> V3 {
        let c = r.dot(self.dir);
        if c <= 0.05 {
            return V3::ZERO;
        }
        let (x, y) = (r.dot(self.across) / c, r.dot(self.up) / c);
        let blur = 0.05 + rough * (0.25 + 1.6 * rough);
        let d = rounded_rect(x, y, self.half, self.half[0].min(self.half[1]) * 0.35);
        if d >= blur {
            return V3::ZERO;
        }
        // the same light spread over the blurred outline
        let spread = (self.half[0] / (self.half[0] + blur * 0.55)) * (self.half[1] / (self.half[1] + blur * 0.55));
        self.glare * (smoothstep(blur, -blur, d) * spread * smoothstep(0.05, 0.25, c))
    }

    /// Light arriving on a surface facing `n`; a soft box reaches a little past the terminator.
    #[inline]
    fn on(&self, n: V3) -> V3 {
        let wrap = 0.10 + 0.12 * self.half[0].min(1.0);
        self.power * ((n.dot(self.dir) + wrap) / (1.0 + wrap)).max(0.0)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Rig {
    key: SoftBox,
    fill: SoftBox,
    rims: [SoftBox; 2],
    ambient: V3,
    ground: V3,
    /// Growth of the key's half shadow per unit of distance, on the device itself.
    pub penumbra: f32,
}

/// How much light reaches a point: open sky 0…1, and the key light 0…1.
#[derive(Clone, Copy, Debug)]
pub struct Reach {
    pub sky: f32,
    pub key: f32,
}

impl Reach {
    pub const OPEN: Reach = Reach { sky: 1.0, key: 1.0 };
}

/// A surface's own optics.
#[derive(Clone, Copy, Debug)]
pub struct Material {
    pub color: V3,
    pub rough: f32,
    pub metal: f32,
}

impl Rig {
    pub fn new(p: &LightParams) -> Rig {
        let k = 0.22 + 0.80 * p.key_size;
        Rig {
            key: SoftBox::new(p.key_yaw, p.key_pitch, [k, k * 0.85], p.key * 1.35),
            // opposite the key, low and wide
            fill: SoftBox::new(-p.key_yaw * 1.1, 12.0, [1.1, 0.9], p.fill * 0.9),
            // tall strips behind the device, one each side
            rims: [
                SoftBox::new(p.key_yaw + 180.0 - 62.0, 14.0, [0.34, 1.4], p.rim * 0.9),
                SoftBox::new(p.key_yaw + 180.0 + 58.0, 18.0, [0.30, 1.4], p.rim * 0.7),
            ],
            ambient: p.ambient,
            ground: p.ground,
            penumbra: 0.05 + 0.5 * p.key_size,
        }
    }

    /// The surround seen along `r`: a light ceiling, a soft band at the horizon, the floor below.
    #[inline]
    fn surround(&self, r: V3, rough: f32) -> V3 {
        let s = 0.12 + rough * 0.6;
        let ceiling = smoothstep(-s, 0.35 + s, r.y);
        let band = (-(r.y - 0.08) * (r.y - 0.08) / (0.02 + rough * 0.25)).exp();
        self.ambient.tint(self.ground.lerp(V3::splat(0.72), ceiling) + V3::splat(0.16 * band))
    }

    /// Everything a mirror along `r` shows.
    #[inline]
    pub fn mirror(&self, r: V3, rough: f32, reach: Reach) -> V3 {
        let boxes = self.fill.seen(r, rough) + self.rims[0].seen(r, rough) + self.rims[1].seen(r, rough);
        (self.surround(r, rough) + boxes) * (0.35 + 0.65 * reach.sky) + self.key.seen(r, rough) * reach.key
    }

    /// Light scattered by a white matte surface facing `n`.
    #[inline]
    pub fn diffuse(&self, n: V3, reach: Reach) -> V3 {
        let sky = self.ambient * (0.34 + 0.22 * n.y);
        (sky + self.fill.on(n) * 0.55 + self.rims[0].on(n) * 0.25 + self.rims[1].on(n) * 0.25) * reach.sky + self.key.on(n) * (0.62 * reach.key)
    }

    /// Colour of an opaque surface with normal `n` seen from direction `v` (both unit).
    pub fn shade(&self, m: &Material, n: V3, v: V3, reach: Reach) -> V3 {
        let nv = n.dot(v).max(1e-3);
        let r = n * (2.0 * n.dot(v)) - v;
        let f0 = V3::splat(0.04).lerp(m.color, m.metal);
        let (scale, bias) = split_sum(m.rough, nv);
        let gloss = self.mirror(r, m.rough, reach).tint(f0 * scale + V3::splat(bias));
        let matte = self.diffuse(n, reach).tint(m.color) * (1.0 - m.metal);
        shoulder(gloss + matte)
    }

    /// The shade a box casts in the key light. `penumbra` is the growth of the half shadow per unit
    /// of distance. `None` for a plate lit edge-on, which casts next to nothing.
    pub fn shade_of(&self, b: &Block, penumbra: f32) -> Option<Shade> {
        // every box is a thin plate: follow the light back to the plate's middle plane, which is a
        // linear map from the lit point to the place on the plate and the distance
        let d = b.xf.dir_inv(self.key.dir);
        if d.z.abs() < 1e-3 {
            return None;
        }
        let k = 1.0 / b.xf.k;
        let [ax, ay, az] = b.xf.m.map(|a| a * k);
        let (sx, sy) = (d.x / d.z, d.y / d.z);
        let rows = [az * (-1.0 / d.z), ax - az * sx, ay - az * sy];
        let lean = (b.half.z / d.z.abs()).min(b.half.z * 4.0);
        let half = [b.half.x + lean * d.x.abs(), b.half.y + lean * d.y.abs()];
        Some(Shade { rows, offset: rows.map(|r| -r.dot(b.xf.t)), half, radius: b.radius, thickness: b.half.z, penumbra })
    }
}

/// See [`Rig::shade_of`].
#[derive(Clone, Copy, Debug)]
pub struct Shade {
    /// Distance to the plate, then the place on it, as linear functions of the point.
    rows: [V3; 3],
    offset: [f32; 3],
    half: [f32; 2],
    radius: f32,
    thickness: f32,
    penumbra: f32,
}

impl Shade {
    /// Share of the key light that reaches `p` past the plate.
    #[inline]
    pub fn reach(&self, p: V3) -> f32 {
        let t = self.rows[0].dot(p) + self.offset[0];
        if t <= 0.0 {
            return 1.0;
        }
        let soft = 0.012 + t * self.penumbra;
        let e = rounded_rect(self.rows[1].dot(p) + self.offset[1], self.rows[2].dot(p) + self.offset[2], self.half, self.radius);
        if e >= soft {
            return 1.0;
        }
        // a plate smaller than its own half shadow never blocks the whole light, and the shadow
        // starts at the plate's own thickness, not on a line across its middle
        let most = (self.half[0].min(self.half[1]) / (soft * 0.6)).min(1.0);
        1.0 - smoothstep(soft, -soft, e) * most * smoothstep(0.0, self.thickness * 1.6, t)
    }
}

/// Share of a surface's sky (unit normal `n` at `p`, world space) that a box covers, 0…1.
///
/// Lambert's polygon formula summed over the faces of the box that look at `p`; the part below the
/// horizon is not cut off, which only ever darkens less.
pub fn covered(p: V3, n: V3, b: &Block) -> f32 {
    let (o, n) = (b.xf.point_inv(p), b.xf.dir_inv(n));
    let h = b.half;
    // all of the box is behind the surface
    if n.x.abs() * h.x + n.y.abs() * h.y + n.z.abs() * h.z <= n.dot(o) {
        return 0.0;
    }
    let mut sum = 0.0;
    let mut quad = |[a, b, c, d]: [V3; 4]| {
        let (a, b, c, d) = ((a - o).unit(), (b - o).unit(), (c - o).unit(), (d - o).unit());
        let edge = |p: V3, q: V3| {
            let x = p.cross(q);
            angle_over_sine(p.dot(q), x) * n.dot(x)
        };
        sum += edge(a, b) + edge(b, c) + edge(c, d) + edge(d, a);
    };
    if o.x.abs() > h.x {
        let x = h.x.copysign(o.x);
        let s = x.signum();
        quad([v3(x, -h.y * s, -h.z), v3(x, h.y * s, -h.z), v3(x, h.y * s, h.z), v3(x, -h.y * s, h.z)]);
    }
    if o.y.abs() > h.y {
        let y = h.y.copysign(o.y);
        let s = y.signum();
        quad([v3(-h.x, y, -h.z * s), v3(-h.x, y, h.z * s), v3(h.x, y, h.z * s), v3(h.x, y, -h.z * s)]);
    }
    if o.z.abs() > h.z {
        let z = h.z.copysign(o.z);
        let s = z.signum();
        quad([v3(-h.x * s, -h.y, z), v3(h.x * s, -h.y, z), v3(h.x * s, h.y, z), v3(-h.x * s, h.y, z)]);
    }
    // the faces are wound to be seen from outside, which runs clockwise round the viewer's axis
    (-sum / std::f32::consts::TAU).clamp(0.0, 1.0)
}

/// θ ÷ sin θ between unit vectors, from their dot and cross products: the arc cosine written as
/// √(1 − c) times a cubic, whose root divides out. Past a right angle the sine comes from the cross
/// product, which stays exact for a point right beside a long edge.
#[inline]
fn angle_over_sine(c: f32, cross: V3) -> f32 {
    let cubic = |x: f32| 1.570_728_8 + x * (-0.212_114_4 + x * (0.074_261 - 0.018_729_3 * x));
    if c >= 0.0 { cubic(c.min(1.0)) / (1.0 + c).sqrt() } else { (std::f32::consts::PI - cubic(-c) * (1.0 + c).max(0.0).sqrt()) / cross.len().max(1e-9) }
}

/// Fresnel and masking of a rough surface under even light: factor and offset for its base
/// reflectance (the usual fitted split-sum curve).
#[inline]
fn split_sum(rough: f32, nv: f32) -> (f32, f32) {
    let r = [1.0 - rough, 0.0425 - 0.0275 * rough, 1.04 - 0.572 * rough, 0.022 * rough - 0.04];
    let a = (r[0] * r[0]).min((-9.28 * nv).exp2()) * r[0] + r[1];
    (-1.04 * a + r[2], 1.04 * a + r[3])
}

/// Roll highlights off below white instead of clipping them.
#[inline]
pub fn shoulder(c: V3) -> V3 {
    const KNEE: f32 = 0.62;
    let f = |x: f32| if x <= KNEE { x } else { KNEE + (1.0 - KNEE) * (1.0 - (-(x - KNEE) / (1.0 - KNEE)).exp()) };
    v3(f(c.x), f(c.y), f(c.z))
}

#[cfg(test)]
mod tests {
    use super::super::math::Xf;
    use super::*;

    fn rig() -> Rig {
        let w = V3::splat(1.0);
        Rig::new(&LightParams { key_yaw: -38.0, key_pitch: 48.0, key: w, key_size: 0.5, fill: w * 0.35, rim: w * 0.6, ambient: w, ground: w * 0.27 })
    }

    #[test]
    fn sky_cover_matches_known_cases() {
        // an endless wall standing right beside a point on the ground hides half of its sky
        let wall = Block { xf: Xf::translate(v3(0.0, 500.0, -1.0)), half: v3(500.0, 500.0, 0.999), radius: 0.0 };
        let up = v3(0.0, 1.0, 0.0);
        assert!((covered(v3(0.0, 0.0, 0.0), up, &wall) - 0.5).abs() < 0.01);
        // a 2 × 2 plate one unit overhead: the textbook form factor of a parallel square
        let plate = Block { xf: Xf::translate(v3(0.0, 1.001, 0.0)), half: v3(1.0, 0.001, 1.0), radius: 0.0 };
        assert!((covered(V3::ZERO, up, &plate) - 0.554).abs() < 0.01, "{}", covered(V3::ZERO, up, &plate));
        // nothing behind the surface counts, and a turned box is the same box
        assert_eq!(covered(V3::ZERO, -up, &plate), 0.0);
        let turned = Block { xf: Xf::translate(v3(0.0, 1.001, 0.0)).after(&Xf::rot_y(std::f32::consts::FRAC_PI_2)), ..plate };
        assert!((covered(V3::ZERO, up, &turned) - covered(V3::ZERO, up, &plate)).abs() < 1e-3);
    }

    #[test]
    fn the_angle_fit_is_close_everywhere() {
        for i in 1..310 {
            let a = i as f32 / 100.0;
            let cross = v3(0.0, 0.0, a.sin());
            assert!((angle_over_sine(a.cos(), cross) - a / a.sin()).abs() < 1e-3 * a / a.sin() + 1e-3, "{a}");
        }
    }

    #[test]
    fn a_plate_shades_the_ground_behind_it_and_not_in_front() {
        let r = rig();
        let plate = Block { xf: Xf::translate(v3(0.0, 0.5, 0.0)), half: v3(0.3, 0.5, 0.03), radius: 0.05 };
        // the key is front left and high: the shadow falls to the back right
        let shade = r.shade_of(&plate, r.penumbra).unwrap();
        let (behind, front) = (shade.reach(v3(0.25, 0.0, -0.3)), shade.reach(v3(-0.25, 0.0, 0.5)));
        assert!(behind < 0.2 && front > 0.99, "{behind} {front}");
    }

    #[test]
    fn shading_is_finite_and_never_clips() {
        let r = rig();
        for rough in [0.0, 0.3, 1.0] {
            for metal in [0.0, 1.0] {
                for i in 0..200 {
                    let n = direction(i as f32 * 37.0, (i as f32 * 13.0) % 180.0 - 90.0);
                    let v = direction(i as f32 * 11.0, 20.0);
                    let c = r.shade(&Material { color: V3::splat(1.0), rough, metal }, n, v, Reach::OPEN);
                    assert!([c.x, c.y, c.z].iter().all(|x| x.is_finite() && (0.0..=1.0).contains(x)), "{c:?}");
                }
            }
        }
    }
}
