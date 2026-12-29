//! Visibility: which face each of a pixel's sixteen samples sees.
//!
//! Faces are convex and planar, so one is set up as edge functions plus a homography from the frame
//! to its own plane; depth is exact at every sample. The frame is worked in bands of rows. A pixel
//! wholly inside one face stores a single id; only pixels on an edge keep sixteen samples, which is
//! what makes sixteen-sample edges affordable on the CPU.

use super::camera::{Camera, NEAR};
use super::math::V3;
use super::mesh::Mesh;
use super::model::Surface;

/// Samples per edge pixel.
pub const SAMPLES: usize = 16;
/// Rows in a band.
pub const BAND: usize = 16;

/// Sample offsets from the pixel centre: a rank-1 lattice, so no two samples share a row or a
/// column and slow edges step through all sixteen levels.
const fn lattice(step: usize) -> [f32; SAMPLES] {
    let mut o = [0.0; SAMPLES];
    let mut i = 0;
    while i < SAMPLES {
        o[i] = ((i * step % SAMPLES) as f32 + 0.5) / SAMPLES as f32 - 0.5;
        i += 1;
    }
    o
}
pub const SAMPLE_X: [f32; SAMPLES] = lattice(1);
pub const SAMPLE_Y: [f32; SAMPLES] = lattice(5);

/// A face ready to draw.
#[derive(Clone, Debug)]
pub struct Prim {
    pub surface: u32,
    /// Seen in the floor: the scene mirrored about it.
    pub mirrored: bool,
    /// Pixel bounds, end exclusive.
    x: [i32; 2],
    y: [i32; 2],
    edges: std::ops::Range<usize>,
    /// Rows of the frame → plane homography: s/z, t/z and 1/z as `a·x + b·y + c`.
    pub plane: [[f64; 3]; 3],
    /// How far 1/z moves within half a pixel.
    slack: f32,
    /// Local position and normal over the plane: `o + s·u + t·v`.
    pub pos: [V3; 3],
    pub nrm: [V3; 3],
    /// The place in the material's picture over the plane, like `pos`.
    pub uv: [[f32; 2]; 3],
    pub flat: bool,
}

/// The drawable faces of a scene and their edges (`a·x + b·y + c`, unit normals pointing inside).
#[derive(Clone, Debug, Default)]
pub struct Prims {
    pub list: Vec<Prim>,
    edges: Vec<[f64; 3]>,
}

/// A face this close to edge-on lies on the outline of a rounded edge. Thinner than a fifth of a
/// pixel it meets one sample here and none there and shows as a dashed line; without it the outline
/// moves by less than the eye can see.
const EDGE_ON: f32 = 0.14;
const SLIVER: f64 = 0.2;

/// The mirror plane of a reflecting floor: `y → 2·floor − y`.
#[derive(Clone, Copy, Debug)]
pub struct Mirror(pub f32);

impl Prims {
    /// Set up every face of `mesh` that faces the camera and touches a `w` × `h` frame.
    pub fn add(&mut self, mesh: &Mesh, surfaces: &[Surface], cam: &Camera, w: usize, h: usize, mirror: Option<Mirror>) {
        let mut poly: Vec<V3> = Vec::with_capacity(96);
        let mut clipped: Vec<V3> = Vec::with_capacity(97);
        for f in &mesh.faces {
            let (Some(s), Some(ix)) = (surfaces.get(f.surface as usize), mesh.idx.get(f.first as usize..(f.first + f.count) as usize)) else { continue };
            let (&[i0, i1, ..], Some(&il)) = (ix, ix.last()) else { continue };
            let world = |i: u32| {
                let p = s.xf.point(mesh.pos.get(i as usize).copied().unwrap_or_default());
                match mirror {
                    Some(Mirror(y)) => V3 { y: 2.0 * y - p.y, ..p },
                    None => p,
                }
            };
            let local = |i: u32| mesh.pos.get(i as usize).copied().unwrap_or_default();
            let normal = |i: u32| mesh.nrm.get(i as usize).copied().unwrap_or_default();
            // the plane's origin and axes in local space
            let (pos, nrm) = if f.flat {
                let n = normal(i0);
                let u = if n.x.abs() > 0.9 { V3 { x: 0.0, y: 1.0, z: 0.0 } } else { V3 { x: 1.0, y: 0.0, z: 0.0 } };
                let u = (u - n * n.dot(u)).unit();
                ([local(i0), u, n.cross(u)], [n, V3::ZERO, V3::ZERO])
            } else {
                let (p, n) = (local(i0), normal(i0));
                ([p, local(i1) - p, local(il) - p], [n, normal(i1) - n, normal(il) - n])
            };
            let uv = if mesh.uv.is_empty() {
                [[0.0; 2]; 3]
            } else {
                let at = |i: u32| mesh.uv.get(i as usize).copied().unwrap_or_default();
                let (a, b, c) = (at(i0), at(i1), at(il));
                [a, [b[0] - a[0], b[1] - a[1]], [c[0] - a[0], c[1] - a[1]]]
            };
            // away from the viewer?
            let mut out = s.xf.dir(pos[1].cross(pos[2]));
            if mirror.is_some() {
                out.y = -out.y;
            }
            let o = world(i0);
            let facing = out.unit().dot((cam.eye - o).unit());
            if facing <= 0.0 || facing.is_nan() {
                continue;
            }
            let dir = |d: V3| {
                let d = s.xf.dir(d) * s.xf.k;
                let d = if mirror.is_some() { V3 { y: -d.y, ..d } } else { d };
                V3 { x: d.dot(cam.right), y: d.dot(cam.up), z: d.dot(cam.fwd) }
            };
            let Some(plane) = homography(cam, [cam.view(o), dir(pos[1]), dir(pos[2])]) else { continue };
            poly.clear();
            poly.extend(ix.iter().map(|i| cam.view(world(*i))));
            clip_near(&poly, &mut clipped);
            let thinnest = if facing < EDGE_ON { SLIVER } else { 0.0 };
            self.push(
                cam,
                (&clipped, thinnest),
                (w, h),
                Prim {
                    surface: f.surface,
                    mirrored: mirror.is_some(),
                    x: [0; 2],
                    y: [0; 2],
                    edges: 0..0,
                    plane,
                    slack: ((plane[2][0].abs() + plane[2][1].abs()) * 0.5) as f32,
                    pos,
                    nrm,
                    uv,
                    flat: f.flat,
                },
            );
        }
    }

    /// Add a face cut to `view`, unless it is out of the frame or thinner than `thinnest` pixels.
    fn push(&mut self, cam: &Camera, (view, thinnest): (&[V3], f64), (w, h): (usize, usize), mut prim: Prim) {
        if view.len() < 3 {
            return;
        }
        let px = |v: &V3| {
            let z = f64::from(v.z);
            [f64::from(cam.cx) + f64::from(cam.fx) * f64::from(v.x) / z, f64::from(cam.cy) - f64::from(cam.fy) * f64::from(v.y) / z]
        };
        let pts: Vec<[f64; 2]> = view.iter().map(px).collect();
        let (mut lo, mut hi, mut area) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2], 0.0);
        for (i, p) in pts.iter().enumerate() {
            let q = pts[(i + 1) % pts.len()];
            area += p[0] * q[1] - q[0] * p[1];
            for k in 0..2 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
        }
        // written so that a NaN fails
        if !(area.abs() > 1e-9 && lo[0] < w as f64 && lo[1] < h as f64 && hi[0] > 0.0 && hi[1] > 0.0) {
            return;
        }
        if area.abs() * 0.5 < thinnest * (hi[0] - lo[0]).hypot(hi[1] - lo[1]) {
            return;
        }
        let range = |lo: f64, hi: f64, n: usize| [lo.floor().clamp(0.0, n as f64) as i32, hi.ceil().clamp(0.0, n as f64) as i32];
        (prim.x, prim.y) = (range(lo[0], hi[0], w), range(lo[1], hi[1], h));
        let first = self.edges.len();
        for (i, p) in pts.iter().enumerate() {
            let q = pts[(i + 1) % pts.len()];
            let (dx, dy) = (q[0] - p[0], q[1] - p[1]);
            let l = dx.hypot(dy);
            if l < 1e-9 {
                continue;
            }
            let k = area.signum() / l;
            let (a, b) = (-dy * k, dx * k);
            self.edges.push([a, b, -(a * p[0] + b * p[1])]);
        }
        prim.edges = first..self.edges.len();
        self.list.push(prim);
    }

    /// Indices of the faces that touch each band of a frame `h` high.
    pub fn bands(&self, h: usize) -> Vec<Vec<u32>> {
        let mut out = vec![Vec::new(); h.div_ceil(BAND)];
        for (i, p) in self.list.iter().enumerate() {
            let (a, b) = (p.y[0].max(0) as usize / BAND, (p.y[1].max(0) as usize).div_ceil(BAND));
            for band in out.iter_mut().take(b).skip(a) {
                band.push(i as u32);
            }
        }
        out
    }
}

/// The map from homogeneous frame pixels to `(s, t, 1) / z` on the plane `o + s·u + t·v`, all in
/// camera axes. `None` for a plane seen edge-on.
fn homography(cam: &Camera, [o, u, v]: [V3; 3]) -> Option<[[f64; 3]; 3]> {
    let col = |d: V3| {
        let (x, y, z) = (f64::from(d.x), f64::from(d.y), f64::from(d.z));
        [f64::from(cam.cx) * z + f64::from(cam.fx) * x, f64::from(cam.cy) * z - f64::from(cam.fy) * y, z]
    };
    let (a, b, c) = (col(u), col(v), col(o));
    let cross = |p: [f64; 3], q: [f64; 3]| [p[1] * q[2] - p[2] * q[1], p[2] * q[0] - p[0] * q[2], p[0] * q[1] - p[1] * q[0]];
    let (r0, r1, r2) = (cross(b, c), cross(c, a), cross(a, b));
    let det = a[0] * r0[0] + a[1] * r0[1] + a[2] * r0[2];
    if !(det.is_finite() && det.abs() > 1e-18) {
        return None;
    }
    let inv = |r: [f64; 3]| [r[0] / det, r[1] / det, r[2] / det];
    Some([inv(r0), inv(r1), inv(r2)])
}

/// Cut a polygon in camera axes at the near plane.
fn clip_near(poly: &[V3], out: &mut Vec<V3>) {
    out.clear();
    for (i, p) in poly.iter().enumerate() {
        let q = poly[(i + 1) % poly.len()];
        if p.z >= NEAR {
            out.push(*p);
        }
        if (p.z >= NEAR) != (q.z >= NEAR) {
            out.push(p.lerp(q, (NEAR - p.z) / (q.z - p.z)));
        }
    }
}

/// Sixteen samples of one edge pixel: face id + 1 (0 = nothing) and 1/z.
#[derive(Clone, Copy, Debug)]
pub struct Cell {
    pub id: [u32; SAMPLES],
    q: [f32; SAMPLES],
}

const EMPTY: Cell = Cell { id: [0; SAMPLES], q: [0.0; SAMPLES] };
/// Marks an id as an index into the band's cells.
const CELL: u32 = 1 << 31;

/// What one pixel sees.
pub enum Seen<'a> {
    Nothing,
    Face(u32),
    Edge(&'a Cell),
}

/// The visibility of one band of rows, reused from band to band.
#[derive(Default)]
pub struct Band {
    w: usize,
    /// First row of the band in the frame.
    y0: usize,
    id: Vec<u32>,
    q: Vec<f32>,
    cells: Vec<Cell>,
}

/// 1/z over the frame relative to the band's first row.
#[derive(Clone, Copy)]
struct Depth {
    x: f32,
    y: f32,
    c: f32,
}

impl Depth {
    fn new(p: &Prim, y0: usize) -> Depth {
        let [a, b, c] = p.plane[2];
        Depth { x: a as f32, y: b as f32, c: (b * y0 as f64 + c) as f32 }
    }
    #[inline]
    fn at(self, x: f32, y: f32) -> f32 {
        self.x * x + self.y * y + self.c
    }
    #[inline]
    fn samples(self, xc: f32, yc: f32) -> [f32; SAMPLES] {
        let c = self.at(xc, yc);
        std::array::from_fn(|i| c + self.x * SAMPLE_X[i] + self.y * SAMPLE_Y[i])
    }
}

impl Band {
    #[inline]
    pub fn seen(&self, row: usize, x: usize) -> Seen<'_> {
        match self.id[row * self.w + x] {
            0 => Seen::Nothing,
            id if id & CELL != 0 => Seen::Edge(&self.cells[(id & !CELL) as usize]),
            id => Seen::Face(id - 1),
        }
    }

    /// Resolve rows `y0..y0 + rows` of a frame `w` wide from the faces listed in `ids`.
    pub fn draw(&mut self, prims: &Prims, ids: &[u32], w: usize, y0: usize, rows: usize) {
        (self.w, self.y0) = (w, y0);
        self.id.clear();
        self.id.resize(w * rows, 0);
        self.q.clear();
        self.q.resize(w * rows, 0.0);
        self.cells.clear();
        let mut edges: Vec<[f32; 4]> = Vec::with_capacity(96);
        let mut near: Vec<[f32; 3]> = Vec::with_capacity(8);
        for &pi in ids {
            let Some(p) = prims.list.get(pi as usize) else { continue };
            edges.clear();
            for &[a, b, c] in &prims.edges[p.edges.clone()] {
                let (fa, fb) = (a as f32, b as f32);
                edges.push([fa, fb, (b * y0 as f64 + c) as f32, (fa.abs() + fb.abs()) * 0.5]);
            }
            let from = (p.y[0].max(0) as usize).max(y0) - y0;
            let to = (p.y[1].max(0) as usize).min(y0 + rows).saturating_sub(y0);
            for row in from..to {
                self.row(prims, pi, row, &edges, &mut near);
            }
        }
    }

    /// One row of one face. `near` is scratch: the edges a partly covered pixel is tested against.
    fn row(&mut self, prims: &Prims, pi: u32, row: usize, edges: &[[f32; 4]], near: &mut Vec<[f32; 3]>) {
        let p = &prims.list[pi as usize];
        let yc = row as f32 + 0.5;
        // pixels the face may touch, and those it covers whole
        let (mut m0, mut m1) = (p.x[0] as f32, p.x[1] as f32);
        let (mut f0, mut f1) = (m0, m1);
        near.clear();
        for &[a, b, c, ext] in edges {
            let k = b * yc + c;
            if a.abs() < 1e-6 {
                if k < -ext {
                    return;
                }
                if k < ext {
                    f1 = f0 - 1.0;
                    near.push([a, b, c]);
                }
                continue;
            }
            // pixel index where the centre value passes ∓ext
            let (touch, whole) = ((-ext - k) / a - 0.5, (ext - k) / a - 0.5);
            if a > 0.0 {
                m0 = m0.max(touch.floor());
                f0 = f0.max(whole.ceil());
            } else {
                m1 = m1.min(touch.ceil() + 1.0);
                f1 = f1.min(whole.floor() + 1.0);
            }
            near.push([a, b, c]);
        }
        if m0 >= m1 || m0.is_nan() || m1.is_nan() {
            return;
        }
        let (m0, m1) = (m0 as usize, (m1 as usize).min(self.w));
        let (f0, f1) = if f0 < f1 { ((f0.max(0.0) as usize).clamp(m0, m1), (f1.max(0.0) as usize).clamp(m0, m1)) } else { (m1, m1) };
        let d = Depth::new(p, self.y0);
        for x in (m0..f0).chain(f1..m1) {
            let xc = x as f32 + 0.5;
            let mut mask = [true; SAMPLES];
            for &[a, b, c] in near.iter() {
                let e = a * xc + b * yc + c;
                if e >= (a.abs() + b.abs()) * 0.5 {
                    continue;
                }
                for i in 0..SAMPLES {
                    mask[i] &= e + a * SAMPLE_X[i] + b * SAMPLE_Y[i] >= -1e-5;
                }
            }
            if mask.iter().any(|m| *m) {
                self.samples(prims, pi, d, (x, row), &mask);
            }
        }
        self.span(prims, pi, d, (f0, f1), row);
    }

    /// Pixels a face covers whole.
    fn span(&mut self, prims: &Prims, pi: u32, d: Depth, (x0, x1): (usize, usize), row: usize) {
        let (base, slack) = (row * self.w, prims.list[pi as usize].slack);
        for x in x0..x1 {
            let i = base + x;
            let q = d.at(x as f32 + 0.5, row as f32 + 0.5);
            let cur = self.id[i];
            if cur == 0 {
                self.id[i] = pi + 1;
                self.q[i] = q;
                continue;
            }
            if cur & CELL == 0 {
                let gap = q - self.q[i];
                let both = slack + prims.list[(cur - 1) as usize].slack;
                if gap > both {
                    self.id[i] = pi + 1;
                    self.q[i] = q;
                    continue;
                }
                if gap < -both {
                    continue;
                }
            }
            self.samples(prims, pi, d, (x, row), &[true; SAMPLES]);
        }
    }

    /// Depth-test the masked samples of one pixel.
    fn samples(&mut self, prims: &Prims, pi: u32, d: Depth, (x, row): (usize, usize), mask: &[bool; SAMPLES]) {
        let i = row * self.w + x;
        let (xc, yc) = (x as f32 + 0.5, row as f32 + 0.5);
        let cur = self.id[i];
        let slot = if cur & CELL != 0 {
            (cur & !CELL) as usize
        } else {
            let cell = match cur {
                0 => EMPTY,
                id => Cell { id: [id; SAMPLES], q: Depth::new(&prims.list[(id - 1) as usize], self.y0).samples(xc, yc) },
            };
            self.cells.push(cell);
            self.id[i] = CELL | (self.cells.len() - 1) as u32;
            self.cells.len() - 1
        };
        let q = d.samples(xc, yc);
        let cell = &mut self.cells[slot];
        for s in 0..SAMPLES {
            if mask[s] && q[s] > cell.q[s] {
                cell.id[s] = pi + 1;
                cell.q[s] = q[s];
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::camera::CameraParams;
    use super::super::math::{Xf, v3};
    use super::super::mesh::{Slab, SlabSurfaces};
    use super::super::model::Kind;
    use super::*;

    fn scene(xf: Xf, half: V3, w: usize, h: usize) -> (Prims, Camera) {
        let mut m = Mesh::default();
        Slab { half, radius: 0.0, bevel_front: 0.0, bevel_back: 0.0 }.add_to(&mut m, SlabSurfaces { front: 0, side: 0, back: 0 });
        let cam = Camera::new(&CameraParams { yaw: 0.0, pitch: 0.0, roll: 0.0, distance: 1.0, fov: 30.0, pan: [0.0; 2] }, w, h, 1.0);
        let mut p = Prims::default();
        p.add(&m, &[Surface { kind: Kind::Body, xf, part: 0 }], &cam, w, h, None);
        (p, cam)
    }

    /// Coverage of every pixel.
    fn coverage(p: &Prims, w: usize, h: usize) -> Vec<f32> {
        let mut out = Vec::new();
        let mut band = Band::default();
        for (b, ids) in p.bands(h).iter().enumerate() {
            let (y0, rows) = (b * BAND, BAND.min(h - b * BAND));
            band.draw(p, ids, w, y0, rows);
            for r in 0..rows {
                for x in 0..w {
                    out.push(match band.seen(r, x) {
                        Seen::Nothing => 0.0,
                        Seen::Face(_) => 1.0,
                        Seen::Edge(c) => c.id.iter().filter(|i| **i != 0).count() as f32 / SAMPLES as f32,
                    });
                }
            }
        }
        out
    }

    #[test]
    fn covered_area_matches_the_projection_with_no_cracks() {
        for deg in [0.0, 7.0, 33.0, 45.0, 90.0] {
            let (w, h) = (320, 180);
            let (p, cam) = scene(Xf::rot_z(f32::to_radians(deg)), v3(0.6, 0.4, 0.05), w, h);
            let c = coverage(&p, w, h);
            let area: f32 = c.iter().sum();
            // the front face, at z = 0.05, hides everything behind it
            let k = 90.0 / 1.0 * (cam.eye.z / (cam.eye.z - 0.05));
            let want = 1.2 * 0.8 * k * k;
            assert!((area - want).abs() / want < 0.004, "{deg}°: {area} vs {want}");
            // inside, every pixel is whole: no hairline between neighbouring faces
            assert_eq!(c[90 * w + 160], 1.0);
        }
    }

    #[test]
    fn an_eye_inside_the_solid_or_a_plate_across_the_near_plane_is_harmless() {
        let (w, h) = (64, 36);
        for z in [3.7, 3.74, 3.0, -50.0, 10.0] {
            let (p, _) = scene(Xf::translate(v3(0.0, 0.0, z)).after(&Xf::rot_y(0.9)), v3(2.0, 2.0, 0.5), w, h);
            assert_eq!(coverage(&p, w, h).len(), w * h);
        }
    }
}
