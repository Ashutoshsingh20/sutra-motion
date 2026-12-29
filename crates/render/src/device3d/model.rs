//! The four devices: generic shapes of our own, sized from the scene's parameters.
//!
//! A model is built in device units (the longer side of the screen is 2) and placed by
//! [`build`] so that at 100 % scale the device fills most of a frame 2 units high.

use std::sync::Arc;

use super::Shape;
use super::imported::Paint;
use super::math::{V3, Xf, v3};
use super::mesh::{Mesh, Slab, SlabSurfaces};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Device {
    Phone,
    Laptop,
    Monitor,
    Tablet,
}

impl Device {
    /// The `device` choice; an index a newer build wrote falls back to the phone.
    pub fn from_index(i: u32) -> Device {
        match i {
            1 => Device::Laptop,
            2 => Device::Monitor,
            3 => Device::Tablet,
            _ => Device::Phone,
        }
    }
    /// Width over height of the standard screen.
    pub fn standard_aspect(self) -> f32 {
        match self {
            Device::Phone => 9.0 / 19.5,
            Device::Laptop => 16.0 / 10.0,
            Device::Monitor => 16.0 / 9.0,
            Device::Tablet => 4.0 / 3.0,
        }
    }
    /// The screen shapes Match Clip may give the device before it stops looking like one.
    fn aspect_range(self) -> (f32, f32) {
        match self {
            Device::Phone => (0.40, 0.80),
            Device::Laptop => (1.2, 2.0),
            Device::Monitor => (0.5, 3.6),
            Device::Tablet => (0.56, 1.8),
        }
    }
    /// The screen's width over height for a picture of `clip` aspect.
    pub fn matched_aspect(self, clip: f32) -> f32 {
        let (lo, hi) = self.aspect_range();
        if clip.is_finite() && clip > 0.0 { clip.clamp(lo, hi) } else { self.standard_aspect() }
    }
    /// How much of the frame the device fills at 100 %.
    fn fill(self) -> f32 {
        match self {
            Device::Phone => 0.80,
            Device::Laptop => 0.57,
            Device::Monitor => 0.76,
            Device::Tablet => 0.74,
        }
    }
}

/// The glass front of a device.
#[derive(Clone, Copy, Debug)]
pub struct Front {
    /// Half size and corner radius of the glass inside the metal rim.
    pub glass: [f32; 2],
    pub glass_r: f32,
    pub screen: [f32; 2],
    pub screen_r: f32,
    /// Centre of the screen above the middle of the glass.
    pub screen_y: f32,
    /// A camera dot in the bezel: x, y and radius.
    pub camera: Option<[f32; 3]>,
}

/// The top of a laptop base, in local units: +y towards the hinge.
#[derive(Clone, Copy, Debug)]
pub struct Deck {
    pub keyboard: [f32; 4],
    pub trackpad: [f32; 4],
}

#[derive(Clone, Copy, Debug)]
pub enum Kind {
    /// The coloured body.
    Body,
    /// Dark plastic: hinge, feet.
    Dark,
    /// A round lens on the back.
    Lens,
    Front(Front),
    Deck(Deck),
    /// A material of the user's own model, by number.
    Paint(usize),
}

/// A shaded surface and where its local axes sit in the world.
#[derive(Clone, Copy, Debug)]
pub struct Surface {
    pub kind: Kind,
    pub xf: Xf,
    /// The part it belongs to: a part never shades itself with its own box.
    pub part: usize,
}

/// An oriented box, for shadows and occlusion.
#[derive(Clone, Copy, Debug)]
pub struct Block {
    pub xf: Xf,
    pub half: V3,
    /// Corner radius of its outline.
    pub radius: f32,
}

#[derive(Clone, Debug, Default)]
pub struct Model {
    /// Shared: a model of the user's own is large, and is placed anew for every picture.
    pub mesh: Arc<Mesh>,
    pub surfaces: Vec<Surface>,
    pub blocks: Vec<Block>,
    /// Surface index of the glass front with the screen.
    pub front: usize,
}

/// The parts before placement: transforms are in device units.
#[derive(Default)]
struct Builder {
    model: Model,
}

impl Builder {
    fn surface(&mut self, kind: Kind, xf: Xf) -> u32 {
        self.model.surfaces.push(Surface { kind, xf, part: self.model.blocks.len() });
        (self.model.surfaces.len() - 1) as u32
    }
    /// Add a slab as one part; `front` and `back` name the surfaces of its flat faces.
    fn slab(&mut self, xf: Xf, s: Slab, side: Kind, front: Kind, back: Kind) -> u32 {
        let surf = SlabSurfaces { front: self.surface(front, xf), side: self.surface(side, xf), back: self.surface(back, xf) };
        self.part(xf, s, surf);
        surf.front
    }
    fn part(&mut self, xf: Xf, s: Slab, surf: SlabSurfaces) {
        // each slab keeps its vertices in its own axes; the surface's transform places them
        let s = s.sane();
        s.add_to(Arc::make_mut(&mut self.model.mesh), surf);
        self.model.blocks.push(Block { xf, half: s.half, radius: s.radius });
    }
    fn plain(&mut self, xf: Xf, s: Slab, kind: Kind) {
        let k = self.surface(kind, xf);
        self.part(xf, s, SlabSurfaces { front: k, side: k, back: k });
    }
}

/// Screen half size for an aspect: the longer side is 1.
fn screen_half(aspect: f32) -> [f32; 2] {
    if aspect >= 1.0 { [1.0, 1.0 / aspect] } else { [aspect, 1.0] }
}

/// The measures of a panel with a screen: glass, rim and body round it.
struct Panel {
    slab: Slab,
    front: Front,
}

/// Bezel widths round a screen: sides, top, bottom.
struct Bezels {
    side: f32,
    top: f32,
    bottom: f32,
}

struct PanelLook {
    bezels: Bezels,
    /// Metal rim between the glass and the rounded edge.
    rim: f32,
    half_thickness: f32,
    radius: f32,
    bevel: [f32; 2],
    camera: f32,
}

fn panel(sh: &Shape, screen: [f32; 2], look: &PanelLook) -> Panel {
    let k = sh.bezel;
    let (side, top, bottom) = (look.bezels.side * k, look.bezels.top * k, look.bezels.bottom * k);
    let hz = look.half_thickness * sh.thickness;
    let bevel = [(look.bevel[0] * sh.bevel).min(hz), (look.bevel[1] * sh.bevel).min(hz)];
    let glass = [screen[0] + side, screen[1] + (top + bottom) * 0.5];
    let edge = look.rim + bevel[0];
    let slab = Slab { half: v3(glass[0] + edge, glass[1] + edge, hz), radius: look.radius * sh.corner, bevel_front: bevel[0], bevel_back: bevel[1] }.sane();
    let (face, face_r) = slab.front_face();
    let glass = [face[0] - look.rim, face[1] - look.rim];
    let glass_r = (face_r - look.rim).max(0.0);
    let camera = (look.camera > 0.0 && top > look.camera * 2.5).then_some([0.0, glass[1] - top * 0.5, look.camera]);
    let front = Front { glass, glass_r, screen, screen_r: (glass_r - side.min(top)).max(0.0), screen_y: (bottom - top) * 0.5, camera };
    Panel { slab, front }
}

/// Local axes of a plate lying flat: its face looks up, its +y points away from the viewer.
fn lying(t: V3) -> Xf {
    Xf::axes(v3(1.0, 0.0, 0.0), v3(0.0, 0.0, -1.0), v3(0.0, 1.0, 0.0), t)
}

/// Build `sh` standing on y = 0. Returns the model and its height at the reference pose.
fn parts(sh: &Shape) -> (Model, [f32; 2]) {
    let mut b = Builder::default();
    let screen = screen_half(sh.aspect);
    let size = match sh.device {
        Device::Phone => phone(&mut b, sh, screen),
        Device::Tablet => tablet(&mut b, sh, screen),
        Device::Laptop => laptop(&mut b, sh, screen),
        Device::Monitor => monitor(&mut b, sh, screen),
    };
    (b.model, size)
}

fn phone(b: &mut Builder, sh: &Shape, screen: [f32; 2]) -> [f32; 2] {
    let look = PanelLook {
        bezels: Bezels { side: 0.034, top: 0.034, bottom: 0.034 },
        rim: 0.006,
        half_thickness: 0.056,
        radius: 0.165,
        bevel: [0.022, 0.034],
        camera: 0.0,
    };
    let p = panel(sh, screen, &look);
    let h = p.slab.half;
    let at = Xf::translate(v3(0.0, h.y, 0.0));
    b.model.front = b.slab(at, p.slab, Kind::Body, Kind::Front(p.front), Kind::Body) as usize;
    // keys on the right edge: thin plates looking sideways
    for (y, len) in [(h.y * 0.42, 0.085), (h.y * 0.12, 0.15)] {
        let xf = Xf::axes(v3(0.0, 0.0, -1.0), v3(0.0, 1.0, 0.0), v3(1.0, 0.0, 0.0), v3(h.x, h.y + y, 0.0));
        let key = Slab { half: v3(h.z * 0.34, len, 0.009), radius: h.z * 0.3, bevel_front: 0.005, bevel_back: 0.002 };
        b.plain(xf, key, Kind::Body);
    }
    back_camera(b, v3(0.0, h.y * 1.68, -h.z), 0.15, 0.020);
    [h.x, h.y]
}

/// One round lens in a raised ring, centred on the back.
fn back_camera(b: &mut Builder, at: V3, r: f32, rise: f32) {
    let xf = Xf::axes(v3(-1.0, 0.0, 0.0), v3(0.0, 1.0, 0.0), v3(0.0, 0.0, -1.0), at);
    let ring = Slab { half: v3(r, r, rise), radius: r, bevel_front: rise * 0.6, bevel_back: rise * 0.1 };
    b.slab(xf, ring, Kind::Body, Kind::Lens, Kind::Dark);
}

fn tablet(b: &mut Builder, sh: &Shape, screen: [f32; 2]) -> [f32; 2] {
    let look = PanelLook {
        bezels: Bezels { side: 0.062, top: 0.062, bottom: 0.062 },
        rim: 0.006,
        half_thickness: 0.030,
        radius: 0.105,
        bevel: [0.012, 0.020],
        camera: 0.010,
    };
    let p = panel(sh, screen, &look);
    let h = p.slab.half;
    b.model.front = b.slab(Xf::translate(v3(0.0, h.y, 0.0)), p.slab, Kind::Body, Kind::Front(p.front), Kind::Body) as usize;
    back_camera(b, v3(0.0, h.y * 1.80, -h.z), 0.062, 0.010);
    [h.x, h.y]
}

/// Lid angle at which the laptop is measured, so opening it does not resize it.
const LID_REFERENCE_DEG: f32 = 108.0;

fn laptop(b: &mut Builder, sh: &Shape, screen: [f32; 2]) -> [f32; 2] {
    let look = PanelLook {
        bezels: Bezels { side: 0.030, top: 0.036, bottom: 0.052 },
        rim: 0.004,
        half_thickness: 0.015,
        radius: 0.055,
        bevel: [0.005, 0.010],
        camera: 0.0065,
    };
    let lid = panel(sh, screen, &look);
    let (lw, lh, lt) = (lid.slab.half.x, lid.slab.half.y, lid.slab.half.z);
    let base_t = 0.032 * sh.thickness;
    let gap = 0.004;
    let depth = lh + gap;
    // the opened lid leans back past the base: the middle of the whole is behind the base's
    let forward = 0.12;
    let base = Slab { half: v3(lw, depth, base_t), radius: look.radius * sh.corner, bevel_front: 0.006 * sh.bevel, bevel_back: 0.024 * sh.bevel };
    let feet = 0.010;
    let top = feet + base_t * 2.0;
    let key_w = lw * 0.90;
    let deck = Deck { keyboard: [0.0, depth * 0.30, key_w, depth * 0.44], trackpad: [0.0, -depth * 0.58, lw * 0.30, depth * 0.34] };
    b.slab(lying(v3(0.0, feet + base_t, forward)), base, Kind::Body, Kind::Deck(deck), Kind::Dark);
    for (x, z) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
        let foot = Slab { half: v3(0.09, 0.02, feet), radius: 0.02, bevel_front: 0.002, bevel_back: 0.002 };
        b.plain(lying(v3(x * lw * 0.78, feet * 1.2, forward + z * depth * 0.82)), foot, Kind::Dark);
    }
    // the lid turns about its own mid-plane, just above the back of the base
    let clearance = 0.003;
    let axis = v3(0.0, top + lt + clearance, forward - depth + gap);
    let a = sh.lid_deg.to_radians();
    let (s, c) = a.sin_cos();
    let (up, out) = (v3(0.0, s, c), v3(0.0, -c, s));
    let lid_xf = Xf::axes(v3(1.0, 0.0, 0.0), up, out, axis + up * (lh + gap));
    b.model.front = b.slab(lid_xf, lid.slab, Kind::Body, Kind::Front(lid.front), Kind::Body) as usize;
    let r = lt + clearance * 0.7;
    let hinge = Slab { half: v3(lw * 0.62, r, r), radius: r, bevel_front: r, bevel_back: r };
    b.plain(Xf::translate(axis), hinge, Kind::Dark);
    [lw, (top + 2.0 * lh * LID_REFERENCE_DEG.to_radians().sin()) * 0.5]
}

fn monitor(b: &mut Builder, sh: &Shape, screen: [f32; 2]) -> [f32; 2] {
    let look = PanelLook {
        bezels: Bezels { side: 0.018, top: 0.018, bottom: 0.030 },
        rim: 0.004,
        half_thickness: 0.026,
        radius: 0.030,
        bevel: [0.006, 0.018],
        camera: 0.0,
    };
    let p = panel(sh, screen, &look);
    let h = p.slab.half;
    let base_t = 0.012 * sh.thickness.clamp(0.5, 2.0);
    let lift = 0.24;
    let bottom = base_t * 2.0 + lift;
    // the panel stands a little in front of the neck
    let front = Xf::translate(v3(0.0, bottom + h.y, 0.05));
    b.model.front = b.slab(front, p.slab, Kind::Body, Kind::Front(p.front), Kind::Body) as usize;
    let neck_top = bottom + h.y * 0.95;
    let neck = Slab { half: v3(0.115, neck_top * 0.5, 0.020), radius: 0.03, bevel_front: 0.012, bevel_back: 0.012 };
    b.plain(Xf::translate(v3(0.0, neck_top * 0.5 + base_t, 0.05 - h.z - 0.018)), neck, Kind::Body);
    let foot = Slab { half: v3(0.36, 0.22, base_t), radius: 0.05, bevel_front: base_t * 0.8, bevel_back: base_t * 0.2 };
    b.plain(lying(v3(0.0, base_t, 0.02)), foot, Kind::Body);
    [h.x, bottom * 0.5 + h.y]
}

/// How much a device is scaled to fill its share of the frame, from its size at the reference pose.
fn fit([hw, hh]: [f32; 2], device: Device, frame_aspect: f32) -> f32 {
    device.fill() * (1.0 / hh.max(1e-3)).min(frame_aspect / hw.max(1e-3))
}

/// Half width and height of the device at 100 % scale, in stage units.
pub fn half_size(sh: &Shape, frame_aspect: f32) -> [f32; 2] {
    let size = parts(sh).1;
    size.map(|v| v * fit(size, sh.device, frame_aspect))
}

/// A placed model: world units, the middle of the reference pose on the device's position.
pub struct Placed {
    pub model: Model,
    /// Height of the floor under the device before the Floor Distance.
    pub floor_y: f32,
    /// The materials of the user's own model. Empty for a device.
    pub paints: Arc<Vec<Paint>>,
}

/// Build the device and place it: `scale` 1 fills most of a frame 2 units high and `aspect` × 2
/// wide, `turn` rotates it about its middle and `pos` moves it.
pub fn build(sh: &Shape, frame_aspect: f32, scale: f32, turn: &Xf, pos: V3) -> Placed {
    let (mut model, [hw, hh]) = parts(sh);
    let k = fit([hw, hh], sh.device, frame_aspect) * scale;
    let local = Xf::scale(k).after(&Xf::translate(v3(0.0, -hh, 0.0)));
    let place = Xf::translate(pos).after(turn).after(&local);
    // the floor is under the lowest corner the turned device reaches, wherever it floats
    let rest = turn.after(&local);
    let mut floor_y = f32::INFINITY;
    for b in &mut model.blocks {
        let at = rest.after(&b.xf);
        let e = b.half;
        let reach = (at.m[0].y * e.x).abs() + (at.m[1].y * e.y).abs() + (at.m[2].y * e.z).abs();
        floor_y = floor_y.min(at.t.y - reach * at.k);
        b.xf = place.after(&b.xf);
    }
    for s in &mut model.surfaces {
        s.xf = place.after(&s.xf);
    }
    Placed { model, floor_y: if floor_y.is_finite() { floor_y } else { -1.0 }, paints: Arc::default() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shape(device: Device) -> Shape {
        Shape { device, aspect: device.standard_aspect(), lid_deg: 108.0, bezel: 1.0, corner: 1.0, thickness: 1.0, bevel: 1.0 }
    }

    const ALL: [Device; 4] = [Device::Phone, Device::Laptop, Device::Monitor, Device::Tablet];

    #[test]
    fn every_device_fits_the_frame_and_stands_on_its_floor() {
        for d in ALL {
            for aspect in [16.0 / 9.0, 1.0, 9.0 / 16.0] {
                let p = build(&shape(d), aspect, 1.0, &Xf::IDENTITY, V3::ZERO);
                let (mut lo, mut hi) = (v3(9.0, 9.0, 9.0), v3(-9.0, -9.0, -9.0));
                for f in &p.model.mesh.faces {
                    let xf = p.model.surfaces[f.surface as usize].xf;
                    for i in &p.model.mesh.idx[f.first as usize..(f.first + f.count) as usize] {
                        let w = xf.point(p.model.mesh.pos[*i as usize]);
                        lo = v3(lo.x.min(w.x), lo.y.min(w.y), lo.z.min(w.z));
                        hi = v3(hi.x.max(w.x), hi.y.max(w.y), hi.z.max(w.z));
                    }
                }
                assert!(hi.y <= 0.9 && lo.y >= -0.9 && hi.x <= 0.9 * aspect, "{d:?} {aspect}: {lo:?} {hi:?}");
                assert!(hi.y > 0.5 || hi.x > 0.5 * aspect, "{d:?} {aspect} is too small: {hi:?}");
                assert!((lo.y - p.floor_y).abs() < 1e-3, "{d:?}: floor {} under {}", p.floor_y, lo.y);
            }
        }
    }

    #[test]
    fn a_closed_lid_rests_on_the_base_and_opens_to_face_the_viewer() {
        let facing = |deg: f32| {
            let p = build(&Shape { lid_deg: deg, ..shape(Device::Laptop) }, 1.78, 1.0, &Xf::IDENTITY, V3::ZERO);
            let s = p.model.surfaces[p.model.front];
            let deck = p.model.surfaces.iter().find(|s| matches!(s.kind, Kind::Deck(_))).unwrap();
            let deck_top = deck.xf.point(v3(0.0, 0.0, p.model.blocks[0].half.z)).y;
            let glass = s.xf.point(v3(0.0, 0.0, p.model.blocks[s.part].half.z)).y;
            (s.xf.m[2], glass - deck_top)
        };
        let (n, gap) = facing(0.0);
        assert!((n - v3(0.0, -1.0, 0.0)).len() < 1e-5, "the closed screen looks down");
        assert!(gap > 0.0 && gap < 0.01, "a sliver above the keys: {gap}");
        assert!((facing(90.0).0 - v3(0.0, 0.0, 1.0)).len() < 1e-5, "at 90° it faces the viewer");
    }

    #[test]
    fn match_clip_shapes_the_screen_within_reason() {
        assert_eq!(Device::Laptop.matched_aspect(16.0 / 9.0), 16.0 / 9.0);
        assert_eq!(Device::Phone.matched_aspect(3.0), 0.80);
        assert_eq!(Device::Tablet.matched_aspect(f32::NAN), 4.0 / 3.0);
    }
}
