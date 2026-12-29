//! The stage camera: orbit round the middle of the stage, pan in its own plane, true perspective.

use super::math::{V3, v3};

/// Vertical field of view at which 100 % distance shows 2 units of height.
pub const REFERENCE_FOV_DEG: f32 = 30.0;
/// Nothing closer to the eye than this is drawn.
pub const NEAR: f32 = 0.02;

/// Camera settings, already sanitised: angles in degrees, distance 1 = 100 %, pan in stage units
/// (the frame is 2 high at 100 %).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CameraParams {
    pub yaw: f32,
    pub pitch: f32,
    pub roll: f32,
    pub distance: f32,
    pub fov: f32,
    pub pan: [f32; 2],
}

/// Eye distance in stage units at 100 %.
pub fn reference_distance() -> f32 {
    1.0 / (REFERENCE_FOV_DEG * 0.5).to_radians().tan()
}

#[derive(Clone, Copy, Debug)]
pub struct Camera {
    pub eye: V3,
    /// Right, up and forward (into the scene).
    pub right: V3,
    pub up: V3,
    pub fwd: V3,
    /// Pixels per unit of x/z and y/z, and the frame centre.
    pub fx: f32,
    pub fy: f32,
    pub cx: f32,
    pub cy: f32,
}

impl Camera {
    /// The camera for a `w` × `h` frame whose pixels are `par` times as wide as high.
    pub fn new(p: &CameraParams, w: usize, h: usize, par: f32) -> Camera {
        let (sy, cy) = p.yaw.to_radians().sin_cos();
        let (sp, cp) = p.pitch.to_radians().sin_cos();
        let (sr, cr) = p.roll.to_radians().sin_cos();
        // from the stage to the eye; right and up come from the same angles, so straight up and
        // straight down are ordinary directions
        let back = v3(sy * cp, sp, cy * cp);
        let right0 = v3(cy, 0.0, -sy);
        let up0 = v3(-sy * sp, cp, -cy * sp);
        let (right, up) = (right0 * cr + up0 * sr, up0 * cr - right0 * sr);
        let target = right0 * p.pan[0] + up0 * p.pan[1];
        let fy = h as f32 * 0.5 / (p.fov * 0.5).to_radians().tan();
        Camera { eye: target + back * (reference_distance() * p.distance), right, up, fwd: -back, fx: fy / par, fy, cx: w as f32 * 0.5, cy: h as f32 * 0.5 }
    }

    /// Position in camera axes: right, up, depth.
    #[inline]
    pub fn view(&self, p: V3) -> V3 {
        let d = p - self.eye;
        v3(d.dot(self.right), d.dot(self.up), d.dot(self.fwd))
    }

    /// Frame pixel of a stage point, `None` behind the camera.
    pub fn project(&self, p: V3) -> Option<[f32; 2]> {
        let v = self.view(p);
        (v.z > NEAR).then_some([self.cx + self.fx * v.x / v.z, self.cy - self.fy * v.y / v.z])
    }

    /// Direction from the eye through frame pixel `(x, y)`, one unit deep (not normalised).
    #[inline]
    pub fn ray(&self, x: f32, y: f32) -> V3 {
        self.fwd + self.right * ((x - self.cx) / self.fx) + self.up * ((self.cy - y) / self.fy)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cam(yaw: f32, pitch: f32, roll: f32) -> Camera {
        Camera::new(&CameraParams { yaw, pitch, roll, distance: 1.0, fov: 30.0, pan: [0.0; 2] }, 1920, 1080, 1.0)
    }

    #[test]
    fn a_centred_camera_shows_two_units_of_height() {
        let c = cam(0.0, 0.0, 0.0);
        let near = |a: Option<[f32; 2]>, b: [f32; 2]| {
            let a = a.unwrap();
            assert!((a[0] - b[0]).abs() < 0.01 && (a[1] - b[1]).abs() < 0.01, "{a:?} vs {b:?}");
        };
        near(c.project(V3::ZERO), [960.0, 540.0]);
        near(c.project(v3(0.0, 1.0, 0.0)), [960.0, 0.0]);
        near(c.project(v3(1.0, -1.0, 0.0)), [1500.0, 1080.0]);
    }

    #[test]
    fn the_basis_stays_orthonormal_at_the_poles_and_rays_invert_projection() {
        for (y, p, r) in [(0.0, 90.0, 0.0), (45.0, -90.0, 30.0), (200.0, 33.0, -70.0)] {
            let c = cam(y, p, r);
            assert!((c.right.cross(c.up) + c.fwd).len() < 1e-5, "{y} {p} {r}");
            let point = v3(0.2, -0.1, 0.3);
            let px = c.project(point).unwrap();
            let ray = c.ray(px[0], px[1]);
            let depth = c.view(point).z;
            assert!((c.eye + ray * depth - point).len() < 1e-4);
        }
    }

    #[test]
    fn positive_yaw_moves_the_eye_to_the_right_and_positive_pitch_up() {
        assert!(cam(30.0, 0.0, 0.0).eye.x > 0.5);
        assert!(cam(0.0, 30.0, 0.0).eye.y > 0.5);
    }
}
