//! What is behind the device: the background fill, and the shadows on an unseen floor.

use super::camera::Camera;
use super::light::{Rig, Shade, covered};
use super::math::{V3, smoothstep, v3};
use super::model::Block;
use crate::effects::dec;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Background {
    Transparent,
    Solid,
    Linear,
    Radial,
}

/// Background settings; colours are display-encoded, as picked.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BackgroundParams {
    pub kind: Background,
    pub a: [f32; 3],
    pub b: [f32; 3],
    /// Direction the gradient runs: 0° up, 90° right.
    pub angle_deg: f32,
}

const RAMP: usize = 1024;

/// The background fill. Gradients run in display-encoded colour, where they look even.
pub struct Fill {
    kind: Background,
    /// Linear colours along the gradient, opaque.
    ramp: Vec<[f32; 4]>,
    /// Displayed width over height.
    aspect: f32,
    /// Gradient position per pixel across and down, and at the frame's corner.
    along: [f32; 3],
    /// Pixels to offsets from the middle in frame heights.
    unit: [f32; 2],
    /// Share of the gradient that moves the colour by one 8-bit step.
    step: f32,
}

impl Fill {
    pub fn new(p: BackgroundParams, w: usize, h: usize, par: f32) -> Fill {
        let aspect = w as f32 * par / h as f32;
        let (s, c) = p.angle_deg.to_radians().sin_cos();
        // the ends land on the frame's corners
        let reach = ((aspect * s).abs() + c.abs()).max(1e-3);
        let n = match p.kind {
            Background::Transparent => 0,
            Background::Solid => 1,
            _ => RAMP,
        };
        let ramp = (0..n)
            .map(|i| i as f32 / (RAMP - 1) as f32)
            .map(|t| dec(std::array::from_fn(|k| p.a[k] + (p.b[k] - p.a[k]) * t)))
            .map(|[r, g, b]| [r, g, b, 1.0])
            .collect();
        let change = (0..3).map(|k| (p.b[k] - p.a[k]).abs()).fold(0.0, f32::max);
        let (u, v) = (aspect * s / reach, -c / reach);
        Fill {
            kind: p.kind,
            ramp,
            aspect,
            along: [u / w as f32, v / h as f32, 0.5 - (u + v) * 0.5],
            unit: [aspect / w as f32, 1.0 / h as f32],
            step: 1.0 / (255.0 * change.max(1.0 / 255.0)),
        }
    }

    /// Premultiplied linear colour behind frame position `(x, y)`; `dither` is −0.5…0.5 and hides
    /// the steps of an 8-bit gradient.
    #[inline]
    pub fn at(&self, x: f32, y: f32, dither: f32) -> [f32; 4] {
        let t = match self.kind {
            Background::Transparent | Background::Solid => 0.0,
            Background::Linear => self.along[2] + x * self.along[0] + y * self.along[1] + dither * self.step,
            Background::Radial => {
                let (u, v, a) = (x * self.unit[0] - self.aspect * 0.5, y * self.unit[1] - 0.45, self.aspect * 0.5);
                ((u * u + v * v) / (a * a + 0.55 * 0.55)).sqrt() + dither * self.step
            }
        };
        let last = self.ramp.len().saturating_sub(1);
        self.ramp.get((t.clamp(0.0, 1.0) * last as f32 + 0.5) as usize).copied().unwrap_or([0.0; 4])
    }
}

/// Shadow settings, 0…1 (`gap` in stage units).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShadowParams {
    pub contact: f32,
    pub cast: f32,
    pub softness: f32,
    pub gap: f32,
    pub reflection: f32,
}

/// Cells along each side of the contact-shadow map.
const MAP: usize = 144;

/// The shadows on the floor at height `y`.
pub struct Floor {
    pub y: f32,
    cast: f32,
    contact: f32,
    shades: Vec<Shade>,
    /// Sky covered by the device over a square of floor.
    map: Vec<f32>,
    origin: [f32; 2],
    cell: f32,
    /// Distance from the middle at which the shadows have faded out.
    reach: f32,
}

impl Floor {
    pub fn new(p: &ShadowParams, y: f32, rig: &Rig, blocks: &[Block]) -> Floor {
        let blocks: Vec<Block> = blocks.iter().filter(|b| b.half.x.max(b.half.y) > 0.05).copied().collect();
        let (mut lo, mut hi) = ([f32::INFINITY; 2], [f32::NEG_INFINITY; 2]);
        for b in &blocks {
            for (k, at) in [(0, [b.xf.m[0].x, b.xf.m[1].x, b.xf.m[2].x, b.xf.t.x]), (1, [b.xf.m[0].z, b.xf.m[1].z, b.xf.m[2].z, b.xf.t.z])] {
                let r = ((at[0] * b.half.x).abs() + (at[1] * b.half.y).abs() + (at[2] * b.half.z).abs()) * b.xf.k;
                lo[k] = lo[k].min(at[3] - r);
                hi[k] = hi[k].max(at[3] + r);
            }
        }
        if !(lo[0] <= hi[0] && lo[1] <= hi[1]) {
            (lo, hi) = ([0.0; 2], [0.0; 2]);
        }
        let size = (hi[0] - lo[0]).max(hi[1] - lo[1]);
        let span = size + 2.0 * (0.9 * size).max(0.2);
        let cell = span / (MAP - 1) as f32;
        let origin = [(lo[0] + hi[0] - span) * 0.5, (lo[1] + hi[1] - span) * 0.5];
        let mut map = Vec::new();
        if p.contact > 0.0 {
            use rayon::prelude::*;
            map = (0..MAP * MAP)
                .into_par_iter()
                .with_min_len(MAP)
                .map(|i| {
                    // from just below the floor, so what a part stands on is covered, not open
                    let at = v3(origin[0] + (i % MAP) as f32 * cell, y - cell * 0.35, origin[1] + (i / MAP) as f32 * cell);
                    blocks.iter().map(|b| covered(at, v3(0.0, 1.0, 0.0), b)).sum::<f32>().min(1.0)
                })
                .collect();
        }
        let shades = blocks.iter().filter_map(|b| rig.shade_of(b, 0.03 + 0.75 * p.softness)).collect();
        Floor { y, cast: p.cast, contact: p.contact, shades, map, origin, cell, reach: span * 0.5 }
    }

    /// Smooth lookup in the contact map (quadratic B-spline), fading to nothing at its border.
    fn sky_covered(&self, x: f32, z: f32) -> f32 {
        let (u, v) = ((x - self.origin[0]) / self.cell, (z - self.origin[1]) / self.cell);
        let n = (MAP - 1) as f32;
        if !(u > 0.0 && v > 0.0 && u < n && v < n) || self.map.len() < MAP * MAP {
            return 0.0;
        }
        let (i, j) = (u.round(), v.round());
        let weights = |f: f32| [0.5 * (0.5 - f) * (0.5 - f), 0.75 - f * f, 0.5 * (0.5 + f) * (0.5 + f)];
        let (wu, wv) = (weights(u - i), weights(v - j));
        let mut sum = 0.0;
        for (dj, wv) in wv.iter().enumerate() {
            let row = (j as usize + dj).clamp(1, MAP) - 1;
            for (di, wu) in wu.iter().enumerate() {
                let col = (i as usize + di).clamp(1, MAP) - 1;
                sum += self.map[row * MAP + col] * wu * wv;
            }
        }
        let edge = (u.min(n - u).min(v).min(n - v) / (n * 0.22)).min(1.0);
        sum * smoothstep(0.0, 1.0, edge)
    }

    /// Darkness of the floor seen along `ray` from the camera, 0…1.
    #[inline]
    pub fn shadow(&self, cam: &Camera, ray: V3) -> f32 {
        let down = self.y - cam.eye.y;
        // only a camera above the floor sees it, and only below the horizon
        if down >= -1e-4 || ray.y >= -1e-5 {
            return 0.0;
        }
        let p = cam.eye + ray * (down / ray.y);
        let (dx, dz) = (p.x - self.origin[0] - self.reach, p.z - self.origin[1] - self.reach);
        let far = (dx * dx + dz * dz) / (self.reach * self.reach * 2.56);
        if far >= 1.0 {
            return 0.0;
        }
        let far = far.sqrt();
        let sky = self.contact * self.sky_covered(p.x, p.z);
        let key = if self.cast > 0.0 {
            self.cast * (1.0 - self.shades.iter().map(|s| s.reach(p)).product::<f32>()) * (1.0 - smoothstep(0.35, 1.0, far))
        } else {
            0.0
        };
        // contact darkens quickly near the device and lingers softly further out
        1.0 - (1.0 - key) * (1.0 - (sky * 1.7).min(1.0) * (1.0 - 0.25 * sky))
    }

    pub fn is_visible(&self) -> bool {
        self.cast > 0.0 || self.contact > 0.0
    }
}

#[cfg(test)]
mod tests {
    use super::super::camera::CameraParams;
    use super::super::light::LightParams;
    use super::super::math::Xf;
    use super::*;

    fn rig() -> Rig {
        let w = V3::splat(1.0);
        Rig::new(&LightParams { key_yaw: -38.0, key_pitch: 48.0, key: w, key_size: 0.5, fill: w, rim: w, ambient: w, ground: w * 0.27 })
    }

    #[test]
    fn gradients_run_the_way_they_point() {
        let p = BackgroundParams { kind: Background::Linear, a: [0.0; 3], b: [1.0; 3], angle_deg: 180.0 };
        let f = Fill::new(p, 100, 100, 1.0);
        assert!(f.at(50.0, 0.0, 0.0)[0] < 0.01 && f.at(50.0, 100.0, 0.0)[0] > 0.99, "180° runs from the top down");
        let f = Fill::new(BackgroundParams { angle_deg: 90.0, ..p }, 200, 100, 1.0);
        assert!(f.at(0.0, 50.0, 0.0)[0] < 0.01 && f.at(200.0, 50.0, 0.0)[0] > 0.99);
        let f = Fill::new(BackgroundParams { kind: Background::Transparent, ..p }, 10, 10, 1.0);
        assert_eq!(f.at(5.0, 5.0, 0.3), [0.0; 4]);
        let f = Fill::new(BackgroundParams { kind: Background::Solid, a: [1.0, 0.0, 0.0], ..p }, 10, 10, 1.0);
        assert_eq!(f.at(5.0, 5.0, 0.3), [1.0, 0.0, 0.0, 1.0]);
    }

    #[test]
    fn the_shadow_is_darkest_at_the_foot_and_gone_far_away() {
        let r = rig();
        let plate = Block { xf: Xf::translate(v3(0.0, 0.0, 0.0)), half: v3(0.35, 0.8, 0.04), radius: 0.05 };
        let shadows = ShadowParams { contact: 0.6, cast: 0.0, softness: 0.5, gap: 0.0, reflection: 0.0 };
        let f = Floor::new(&shadows, -0.8, &r, &[plate]);
        let cam = Camera::new(&CameraParams { yaw: 0.0, pitch: 20.0, roll: 0.0, distance: 1.0, fov: 30.0, pan: [0.0; 2] }, 320, 180, 1.0);
        let at = |x: f32, z: f32| f.shadow(&cam, v3(x, -0.8, z) - cam.eye);
        assert!(at(0.0, 0.06) > at(0.0, 0.3) && at(0.0, 0.3) > at(0.0, 0.9), "{} {} {}", at(0.0, 0.06), at(0.0, 0.3), at(0.0, 0.9));
        assert_eq!(at(40.0, 0.0), 0.0);
        // from below, or above the horizon, there is no floor
        assert_eq!(f.shadow(&cam, v3(0.0, 0.1, -1.0)), 0.0);
    }
}
