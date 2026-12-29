//! Procedural geometry: rounded slabs made of convex faces.
//!
//! Every device is put together from [`Slab`]s, original shapes generated here. A flat side is one
//! many-sided face rather than a fan of triangles, so its inside has no edges to resolve.

use super::math::{V3, v3};

/// Segments of one rounded corner of the outline.
const CORNER_SEGMENTS: usize = 20;
/// Steps of a rounded edge between the flat face and the side.
const BEVEL_STEPS: usize = 6;

/// A convex planar face: `count` indices from `first` in [`Mesh::idx`], counter-clockwise seen
/// from outside.
#[derive(Clone, Copy, Debug)]
pub struct Face {
    pub first: u32,
    pub count: u32,
    /// Index of the surface that shades it.
    pub surface: u32,
    /// One normal for the whole face; otherwise the normals at corners 0, 1 and last span it.
    pub flat: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Mesh {
    pub pos: Vec<V3>,
    pub nrm: Vec<V3>,
    /// Places in the material's picture, by point. Empty where no surface has one.
    pub uv: Vec<[f32; 2]>,
    pub idx: Vec<u32>,
    pub faces: Vec<Face>,
}

/// The surfaces of a slab: its front (+z), sides with the rounded edges, and back.
#[derive(Clone, Copy, Debug)]
pub struct SlabSurfaces {
    pub front: u32,
    pub side: u32,
    pub back: u32,
}

/// A rounded-rectangle plate centred on the origin, thin along z.
#[derive(Clone, Copy, Debug)]
pub struct Slab {
    pub half: V3,
    /// Corner radius of the outline.
    pub radius: f32,
    /// Radius of the rounded edge around the front and around the back.
    pub bevel_front: f32,
    pub bevel_back: f32,
}

impl Slab {
    /// The slab with radii that fit its size, so the outline never folds over itself.
    pub fn sane(self) -> Slab {
        let half = v3(self.half.x.max(1e-4), self.half.y.max(1e-4), self.half.z.max(1e-4));
        let flat = half.x.min(half.y);
        let bevel = |b: f32| b.clamp(half.z * 0.02, half.z).min(flat * 0.9);
        let (bevel_front, bevel_back) = (bevel(self.bevel_front), bevel(self.bevel_back));
        let radius = self.radius.clamp(bevel_front.max(bevel_back), flat.max(1e-4));
        Slab { half, radius, bevel_front, bevel_back }
    }

    /// Half size of the flat front face and its corner radius.
    pub fn front_face(&self) -> ([f32; 2], f32) {
        let s = self.sane();
        ([s.half.x - s.bevel_front, s.half.y - s.bevel_front], (s.radius - s.bevel_front).max(0.0))
    }

    pub fn add_to(self, m: &mut Mesh, surf: SlabSurfaces) {
        let s = self.sane();
        let outline = outline(&s);
        let n = outline.len();
        // rings from the front face round the side to the back face
        let mut rings: Vec<u32> = Vec::with_capacity(2 * (BEVEL_STEPS + 1));
        for (bevel, sign) in [(s.bevel_front, 1.0f32), (s.bevel_back, -1.0)] {
            for i in 0..=BEVEL_STEPS {
                let i = if sign > 0.0 { i } else { BEVEL_STEPS - i };
                let (sin, cos) = (i as f32 / BEVEL_STEPS as f32 * std::f32::consts::FRAC_PI_2).sin_cos();
                let (inset, z) = (bevel * (1.0 - sin), sign * (s.half.z - bevel * (1.0 - cos)));
                rings.push(m.pos.len() as u32);
                for o in &outline {
                    m.pos.push(v3(o.centre[0] + o.normal[0] * (s.radius - inset), o.centre[1] + o.normal[1] * (s.radius - inset), z));
                    m.nrm.push(v3(o.normal[0] * sin, o.normal[1] * sin, sign * cos));
                }
            }
        }
        for (k, pair) in rings.windows(2).enumerate() {
            let &[a, b] = pair else { continue };
            for j in 0..n {
                let j2 = (j + 1) % n;
                let quad = [a + j as u32, b + j as u32, b + j2 as u32, a + j2 as u32];
                // the wall and the straight runs are rectangles; a rounded corner's edge is not planar
                if k == BEVEL_STEPS || outline[j].normal == outline[j2].normal {
                    m.face(&quad, surf.side, false);
                } else {
                    m.face(&quad[..3], surf.side, false);
                    m.face(&[quad[2], quad[3], quad[0]], surf.side, false);
                }
            }
        }
        if let (Some(&first), Some(&last)) = (rings.first(), rings.last()) {
            let front: Vec<u32> = (0..n as u32).map(|j| first + j).collect();
            let back: Vec<u32> = (0..n as u32).rev().map(|j| last + j).collect();
            m.face(&front, surf.front, true);
            m.face(&back, surf.back, true);
        }
    }
}

impl Mesh {
    fn face(&mut self, idx: &[u32], surface: u32, flat: bool) {
        let first = self.idx.len() as u32;
        self.idx.extend_from_slice(idx);
        self.faces.push(Face { first, count: idx.len() as u32, surface, flat });
    }
}

struct OutlinePoint {
    centre: [f32; 2],
    normal: [f32; 2],
}

/// The outline counter-clockwise seen from +z, starting at the right side's top corner.
fn outline(s: &Slab) -> Vec<OutlinePoint> {
    let (cx, cy) = (s.half.x - s.radius, s.half.y - s.radius);
    let mut out = Vec::with_capacity(4 * (CORNER_SEGMENTS + 1));
    for (q, (sx, sy)) in [(1.0, 1.0), (-1.0, 1.0), (-1.0, -1.0), (1.0, -1.0)].into_iter().enumerate() {
        for i in 0..=CORNER_SEGMENTS {
            // exact axis normals at the ends of each corner, so straight runs share one normal
            let normal = match (i, q) {
                (0, 0) | (CORNER_SEGMENTS, 3) => [1.0, 0.0],
                (0, 1) | (CORNER_SEGMENTS, 0) => [0.0, 1.0],
                (0, 2) | (CORNER_SEGMENTS, 1) => [-1.0, 0.0],
                (0, _) | (CORNER_SEGMENTS, _) => [0.0, -1.0],
                _ => {
                    let (sin, cos) = ((q as f32 + i as f32 / CORNER_SEGMENTS as f32) * std::f32::consts::FRAC_PI_2).sin_cos();
                    [cos, sin]
                }
            };
            out.push(OutlinePoint { centre: [sx * cx, sy * cy], normal });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slab() -> Mesh {
        let mut m = Mesh::default();
        Slab { half: v3(1.0, 0.6, 0.1), radius: 0.2, bevel_front: 0.03, bevel_back: 0.08 }.add_to(&mut m, SlabSurfaces { front: 0, side: 1, back: 2 });
        m
    }

    /// Newell normal and centre of a face.
    fn plane(m: &Mesh, f: &Face) -> (V3, V3) {
        let p: Vec<V3> = m.idx[f.first as usize..(f.first + f.count) as usize].iter().map(|i| m.pos[*i as usize]).collect();
        let mut n = V3::ZERO;
        let mut c = V3::ZERO;
        for i in 0..p.len() {
            n = n + p[i].cross(p[(i + 1) % p.len()]);
            c = c + p[i] * (1.0 / p.len() as f32);
        }
        (n, c)
    }

    #[test]
    fn faces_point_outwards_and_the_hull_is_closed() {
        let m = slab();
        let mut volume = 0.0;
        for f in &m.faces {
            let (n, c) = plane(&m, f);
            let out = v3(c.x - c.x.clamp(-0.8, 0.8), c.y - c.y.clamp(-0.4, 0.4), c.z);
            assert!(n.len() < 1e-9 || n.dot(out) > 0.0, "{f:?} points inwards");
            volume += n.dot(c) / 6.0;
        }
        // a closed hull's volume: between the box without its rounded edges and the box
        assert!(volume > 0.40 && volume < 2.0 * 1.2 * 0.2, "{volume}");
        // every edge is shared by exactly two faces, once in each direction
        let mut edges = std::collections::HashMap::new();
        for f in &m.faces {
            let ix = &m.idx[f.first as usize..(f.first + f.count) as usize];
            for i in 0..ix.len() {
                *edges.entry((ix[i], ix[(i + 1) % ix.len()])).or_insert(0) += 1;
            }
        }
        assert!(edges.iter().all(|((a, b), n)| *n == 1 && edges.get(&(*b, *a)) == Some(&1)));
    }

    #[test]
    fn normals_are_unit_and_extreme_sizes_stay_finite() {
        for (half, r, b) in [(v3(1.0, 0.6, 0.1), 0.2, 0.05), (v3(1.0, 0.6, 0.1), 0.0, 0.0), (v3(0.0, 0.0, 0.0), 5.0, 5.0), (v3(1.0, 1e-6, 3.0), 100.0, 100.0)] {
            let mut m = Mesh::default();
            Slab { half, radius: r, bevel_front: b, bevel_back: b }.add_to(&mut m, SlabSurfaces { front: 0, side: 1, back: 2 });
            assert!(m.pos.iter().all(|p| p.x.is_finite() && p.y.is_finite() && p.z.is_finite()));
            assert!(m.nrm.iter().all(|n| (n.len() - 1.0).abs() < 1e-4));
        }
    }
}
