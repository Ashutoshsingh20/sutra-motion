//! Small vector maths for the device scene (f32; the raster setup widens to f64 where it matters).

use std::ops::{Add, Mul, Neg, Sub};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct V3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

pub const fn v3(x: f32, y: f32, z: f32) -> V3 {
    V3 { x, y, z }
}

impl V3 {
    pub const ZERO: V3 = v3(0.0, 0.0, 0.0);
    #[inline]
    pub fn dot(self, o: V3) -> f32 {
        self.x * o.x + self.y * o.y + self.z * o.z
    }
    #[inline]
    pub fn cross(self, o: V3) -> V3 {
        v3(self.y * o.z - self.z * o.y, self.z * o.x - self.x * o.z, self.x * o.y - self.y * o.x)
    }
    #[inline]
    pub fn len(self) -> f32 {
        self.dot(self).sqrt()
    }
    /// The unit vector, or straight up for a vector with no direction.
    #[inline]
    pub fn unit(self) -> V3 {
        let l = self.len();
        if l > 1e-12 { self * (1.0 / l) } else { v3(0.0, 1.0, 0.0) }
    }
    /// Component-wise product (colours).
    #[inline]
    pub fn tint(self, o: V3) -> V3 {
        v3(self.x * o.x, self.y * o.y, self.z * o.z)
    }
    #[inline]
    pub fn lerp(self, o: V3, t: f32) -> V3 {
        self + (o - self) * t
    }
    pub const fn splat(v: f32) -> V3 {
        v3(v, v, v)
    }
}

impl Add for V3 {
    type Output = V3;
    #[inline]
    fn add(self, o: V3) -> V3 {
        v3(self.x + o.x, self.y + o.y, self.z + o.z)
    }
}
impl Sub for V3 {
    type Output = V3;
    #[inline]
    fn sub(self, o: V3) -> V3 {
        v3(self.x - o.x, self.y - o.y, self.z - o.z)
    }
}
impl Mul<f32> for V3 {
    type Output = V3;
    #[inline]
    fn mul(self, k: f32) -> V3 {
        v3(self.x * k, self.y * k, self.z * k)
    }
}
impl Neg for V3 {
    type Output = V3;
    #[inline]
    fn neg(self) -> V3 {
        v3(-self.x, -self.y, -self.z)
    }
}

/// Rotation with uniform scale, then translation: `p → m · p · k + t` (`m` holds unit columns).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Xf {
    pub m: [V3; 3],
    pub k: f32,
    pub t: V3,
}

impl Xf {
    pub const IDENTITY: Xf = Xf { m: [v3(1.0, 0.0, 0.0), v3(0.0, 1.0, 0.0), v3(0.0, 0.0, 1.0)], k: 1.0, t: V3::ZERO };

    pub fn translate(t: V3) -> Xf {
        Xf { t, ..Self::IDENTITY }
    }
    pub fn axes(x: V3, y: V3, z: V3, t: V3) -> Xf {
        Xf { m: [x, y, z], k: 1.0, t }
    }
    pub fn rot_x(rad: f32) -> Xf {
        let (s, c) = rad.sin_cos();
        Xf { m: [v3(1.0, 0.0, 0.0), v3(0.0, c, s), v3(0.0, -s, c)], ..Self::IDENTITY }
    }
    pub fn rot_y(rad: f32) -> Xf {
        let (s, c) = rad.sin_cos();
        Xf { m: [v3(c, 0.0, -s), v3(0.0, 1.0, 0.0), v3(s, 0.0, c)], ..Self::IDENTITY }
    }
    pub fn rot_z(rad: f32) -> Xf {
        let (s, c) = rad.sin_cos();
        Xf { m: [v3(c, s, 0.0), v3(-s, c, 0.0), v3(0.0, 0.0, 1.0)], ..Self::IDENTITY }
    }
    pub fn scale(k: f32) -> Xf {
        Xf { k, ..Self::IDENTITY }
    }
    /// A direction turned by the rotation (length kept).
    #[inline]
    pub fn dir(&self, d: V3) -> V3 {
        self.m[0] * d.x + self.m[1] * d.y + self.m[2] * d.z
    }
    #[inline]
    pub fn point(&self, p: V3) -> V3 {
        self.dir(p) * self.k + self.t
    }
    /// A world direction in local axes.
    #[inline]
    pub fn dir_inv(&self, d: V3) -> V3 {
        v3(self.m[0].dot(d), self.m[1].dot(d), self.m[2].dot(d))
    }
    #[inline]
    pub fn point_inv(&self, p: V3) -> V3 {
        self.dir_inv(p - self.t) * (1.0 / self.k)
    }
    /// `self ∘ o`: `o` first.
    pub fn after(&self, o: &Xf) -> Xf {
        Xf { m: [self.dir(o.m[0]), self.dir(o.m[1]), self.dir(o.m[2])], k: self.k * o.k, t: self.point(o.t) }
    }
}

#[inline]
pub fn smoothstep(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Signed distance from `(x, y)` to a rounded rectangle centred on the origin (negative inside).
#[inline]
pub fn rounded_rect(x: f32, y: f32, half: [f32; 2], r: f32) -> f32 {
    let (qx, qy) = (x.abs() - half[0] + r, y.abs() - half[1] + r);
    let (ox, oy) = (qx.max(0.0), qy.max(0.0));
    (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - r
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: V3, b: V3) {
        assert!((a - b).len() < 1e-5, "{a:?} vs {b:?}");
    }

    #[test]
    fn transforms_compose_and_invert() {
        let a = Xf::translate(v3(1.0, 2.0, 3.0)).after(&Xf::rot_y(0.7)).after(&Xf::rot_x(-0.4)).after(&Xf::rot_z(1.1)).after(&Xf::scale(0.6));
        let p = v3(0.3, -0.9, 0.2);
        close(a.point_inv(a.point(p)), p);
        close(Xf::rot_y(std::f32::consts::FRAC_PI_2).point(v3(0.0, 0.0, 1.0)), v3(1.0, 0.0, 0.0));
        close(Xf::rot_x(std::f32::consts::FRAC_PI_2).point(v3(0.0, 1.0, 0.0)), v3(0.0, 0.0, 1.0));
        close(a.m[0].cross(a.m[1]), a.m[2]);
    }

    #[test]
    fn rounded_rect_distance() {
        assert!((rounded_rect(0.0, 0.0, [2.0, 1.0], 0.25) + 1.0).abs() < 1e-6);
        assert!((rounded_rect(3.0, 0.0, [2.0, 1.0], 0.25) - 1.0).abs() < 1e-6);
        // the corner is cut back by r (√2 − 1)
        assert!((rounded_rect(2.0, 1.0, [2.0, 1.0], 0.25) - 0.25 * (2f32.sqrt() - 1.0)).abs() < 1e-6);
    }
}
