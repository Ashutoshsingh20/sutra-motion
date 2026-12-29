//! The 3D Device Scene effect (`device_scene`): a clip on the screen of a 3D device.
//!
//! A real scene, drawn on the CPU so monitors and exports show the same picture: geometry from
//! [`model`] (all of it generated here), seen by [`camera`], resolved to sixteen samples at edges by
//! [`raster`], lit by [`light`] and [`shade`], over [`floor`]'s background and shadows. The layer's
//! own picture is the screen's texture ([`screen`]).
//!
//! The effect's output is the whole sequence frame, transparent where there is no scene, whatever
//! the size of the clip: [`crate::item_layer`] gives the layer its new placement
//! ([`crate::scene_placement`]). In place of a device a scene can hold a model of the user's own ([`gltf`],
//! [`imported`]); when that cannot be read the clip is shown as it is. On an adjustment layer, and in isolation, the frame is the picture it is
//! given.

mod camera;
mod floor;
mod gltf;
mod imported;
mod light;
mod math;
mod mesh;
mod model;
mod raster;
mod screen;
mod shade;
#[cfg(test)]
mod tests;

use filmcraft_geom::Affine;
use filmcraft_project::EffectInstance;
use filmcraft_time::Tick;
use rayon::prelude::*;

use crate::effects::{FxCtx, dec, hash3};
use crate::image::Image;
use camera::{Camera, CameraParams};
use filmcraft_project::effect::device::{MODEL_FILE, MODEL_SCREEN, OWN_MODEL};
use floor::{Background, BackgroundParams, Fill, Floor, ShadowParams};
use light::{LightParams, Material, Rig};
use math::{V3, Xf, v3};
use model::{Device, Kind};
use raster::{BAND, Band, Mirror, Prims, SAMPLE_X, SAMPLE_Y, SAMPLES, Seen};
use screen::{Content, Fit, Mapping, Texture};
use shade::Shader;

pub use imported::{About, Stamp as ModelStamp, about as about_model, troubles as model_troubles};
pub use shade::key_direction;

/// The frame a scene is drawn into, in working pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub w: usize,
    pub h: usize,
    /// Width over height of the frame's pixels, and of the clip's.
    pub par: f32,
    pub clip_par: f32,
}

impl Frame {
    /// A frame of square pixels.
    pub fn new(w: usize, h: usize) -> Frame {
        Frame { w, h, par: 1.0, clip_par: 1.0 }
    }
    fn aspect(&self) -> f32 {
        self.w.max(1) as f32 * sane_par(self.par) / self.h.max(1) as f32
    }
}

fn sane_par(p: f32) -> f32 {
    if p.is_finite() { p.clamp(0.1, 10.0) } else { 1.0 }
}

/// The device's own measures, as factors of its standard ones.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Shape {
    device: Device,
    /// Screen width over height.
    aspect: f32,
    lid_deg: f32,
    bezel: f32,
    corner: f32,
    thickness: f32,
    bevel: f32,
}

/// What stands on the stage besides the built-in devices.
#[derive(Clone, Debug)]
enum Own {
    /// A device.
    Nothing,
    Model(std::sync::Arc<imported::Built>),
    /// A model that cannot be shown, and why.
    Trouble(String),
}

impl Own {
    fn of(e: &EffectInstance) -> Own {
        if crate::effects::choice(e, "device") != OWN_MODEL {
            return Own::Nothing;
        }
        let screen = e.param(MODEL_SCREEN).and_then(|p| p.value.as_f64()).filter(|n| *n >= 1.0).map(|n| n as usize - 1);
        match imported::find(crate::effects::text(e, MODEL_FILE), screen) {
            Ok(m) => Own::Model(m),
            Err(why) => Own::Trouble(why),
        }
    }
}

/// The file of the user's own model in the scene `e`, as it is now. `None` for a device, and for any
/// other effect. Pictures that are kept are only good for the file they were made with.
pub fn model_stamp(e: &EffectInstance) -> Option<ModelStamp> {
    let own = e.effect == filmcraft_project::effect::device::DEVICE_SCENE && crate::effects::choice(e, "device") == OWN_MODEL;
    own.then(|| ModelStamp::of(crate::effects::text(e, MODEL_FILE)))
}

/// Every parameter at one time, clamped to what the renderer can draw.
#[derive(Clone, Debug)]
struct Scene {
    own: Own,
    shape: Shape,
    match_clip: bool,
    content: Content,
    body: [f32; 3],
    rough: f32,
    metal: f32,
    bezel_color: [f32; 3],
    brightness: f32,
    reflection: f32,
    pos: V3,
    rot: [f32; 3],
    scale: f32,
    camera: CameraParams,
    light: LightParams,
    shadow: ShadowParams,
    background: BackgroundParams,
}

/// Reads parameters: a missing or non-finite value is the definition's default, and typed values
/// from a damaged project stay in the declared range.
struct Reader<'a> {
    e: &'a EffectInstance,
    t: Tick,
}

impl Reader<'_> {
    fn num(&self, id: &str) -> f32 {
        let def = self.e.def().and_then(|d| d.param(id));
        let fallback = def.and_then(|p| p.default.as_f64()).unwrap_or(0.0);
        let v = if self.e.param(id).is_some() { self.e.f64_at(id, self.t) } else { fallback };
        let v = if v.is_finite() { v } else { fallback };
        match def.map(|p| &p.kind) {
            Some(filmcraft_project::ParamKind::Float { min, max, .. }) => v.clamp(*min, *max) as f32,
            // whole turns drop out, so a huge angle keeps its precision
            _ => (v % 360.0) as f32,
        }
    }
    fn part(&self, id: &str) -> f32 {
        self.num(id) / 100.0
    }
    /// Percent of the frame height in stage units.
    fn stage(&self, id: &str) -> f32 {
        self.num(id) / 50.0
    }
    fn color(&self, id: &str) -> [f32; 3] {
        let c = self.e.param(id).and_then(|p| p.value_at(self.t).as_color()).or_else(|| self.e.def()?.param(id)?.default.as_color()).unwrap_or([1.0; 4]);
        std::array::from_fn(|i| if c[i].is_finite() { c[i].clamp(0.0, 1.0) } else { 0.5 })
    }
    fn light(&self, power: &str, color: &str) -> V3 {
        linear(self.color(color)) * self.part(power)
    }
    fn choice(&self, id: &str) -> u32 {
        crate::effects::choice(self.e, id)
    }
}

fn linear(c: [f32; 3]) -> V3 {
    let c = dec(c);
    v3(c[0], c[1], c[2])
}

impl Scene {
    fn eval(e: &EffectInstance, t: Tick) -> Scene {
        let r = Reader { e, t };
        let background = BackgroundParams {
            kind: match r.choice("background") {
                1 => Background::Solid,
                2 => Background::Linear,
                3 => Background::Radial,
                _ => Background::Transparent,
            },
            a: r.color("bg_color"),
            b: r.color("bg_color2"),
            angle_deg: r.num("bg_angle"),
        };
        // undersides and edges pick up the colour the device stands on
        let ground = match background.kind {
            Background::Transparent => V3::splat(0.27),
            Background::Solid => linear(background.a) * 0.6 + V3::splat(0.03),
            _ => linear(background.b) * 0.6 + V3::splat(0.03),
        };
        let device = Device::from_index(r.choice("device"));
        Scene {
            own: Own::of(e),
            shape: Shape {
                device,
                aspect: device.standard_aspect(),
                lid_deg: r.num("lid_angle"),
                bezel: r.part("bezel"),
                corner: r.part("corner"),
                thickness: r.part("thickness"),
                bevel: r.part("bevel"),
            },
            match_clip: r.choice("screen_shape") == 1,
            content: Content {
                fit: match r.choice("fit") {
                    1 => Fit::Cover,
                    2 => Fit::Stretch,
                    _ => Fit::Contain,
                },
                turns: r.choice("screen_rotation") % 4,
                mirror: crate::effects::b(e, "screen_mirror"),
                scale: r.part("content_scale"),
                offset: [r.part("content_x"), r.part("content_y")],
                crop: [r.part("crop_left"), r.part("crop_top"), r.part("crop_right"), r.part("crop_bottom")],
            },
            body: r.color("body_color"),
            rough: r.part("roughness").clamp(0.04, 1.0),
            metal: r.part("metalness"),
            bezel_color: r.color("bezel_color"),
            brightness: r.part("brightness"),
            reflection: r.part("reflection"),
            pos: v3(r.stage("pos_x"), r.stage("pos_y"), r.stage("pos_z")),
            rot: [r.num("rot_x"), r.num("rot_y"), r.num("rot_z")],
            scale: r.part("scale"),
            camera: CameraParams {
                yaw: r.num("cam_yaw"),
                pitch: r.num("cam_pitch"),
                roll: r.num("cam_roll"),
                distance: r.part("cam_distance"),
                fov: r.num("cam_fov"),
                pan: [r.stage("cam_pan_x"), r.stage("cam_pan_y")],
            },
            light: LightParams {
                key_yaw: r.num("key_yaw"),
                key_pitch: r.num("key_pitch"),
                key: r.light("key_intensity", "key_color"),
                key_size: r.part("key_size"),
                fill: r.light("fill_intensity", "fill_color"),
                rim: r.light("rim_intensity", "rim_color"),
                ambient: r.light("ambient", "ambient_color"),
                ground,
            },
            shadow: ShadowParams {
                contact: r.part("contact_shadow"),
                cast: r.part("floor_shadow"),
                softness: r.part("shadow_softness"),
                gap: r.stage("floor_gap"),
                reflection: r.part("floor_reflection"),
            },
            background,
        }
    }

    fn shape_for(&self, clip: (usize, usize), frame: &Frame) -> Shape {
        let mut shape = self.shape;
        if self.match_clip {
            shape.aspect = shape.device.matched_aspect(screen::display_aspect(clip, sane_par(frame.clip_par), &self.content));
        }
        shape
    }

    /// The device placed on the stage for a clip of `clip` pixels.
    fn place(&self, clip: (usize, usize), frame: &Frame) -> model::Placed {
        let [rx, ry, rz] = self.rot.map(f32::to_radians);
        let turn = Xf::rot_y(ry).after(&Xf::rot_x(rx)).after(&Xf::rot_z(rz));
        if let Own::Model(m) = &self.own {
            return m.place(frame.aspect(), self.scale, &turn, self.pos);
        }
        let shape = self.shape_for(clip, frame);
        model::build(&shape, frame.aspect(), self.scale, &turn, self.pos)
    }
}

/// Replace `img`, the clip's picture, with the scene that shows it, as large as `frame`.
pub fn apply(img: &mut Image, e: &EffectInstance, cx: &FxCtx) {
    let frame = cx.env.map_or_else(|| Frame::new(img.w, img.h), crate::vfx::FxEnv::scene_frame);
    if let (Own::Trouble(why), Some(env)) = (Own::of(e), cx.env) {
        imported::report(&why);
        *img = plain(img, cx, env);
        return;
    }
    *img = render(img, e, cx.t, &frame);
}

/// The clip's own picture in the sequence frame, placed as Motion's defaults place it.
fn plain(img: &Image, cx: &FxCtx, env: &dyn crate::vfx::FxEnv) -> Image {
    let frame = env.scene_frame();
    let k = env.output_scale() / f64::from(cx.mask_scale).max(1e-6);
    let at = Affine::translate(frame.w as f64 / 2.0, frame.h as f64 / 2.0)
        .then_apply(&Affine::scale(k, k))
        .then_apply(&Affine::translate(-(img.w as f64) / 2.0, -(img.h as f64) / 2.0));
    img.transformed(frame.w, frame.h, &at)
}

/// [`apply`] for a scene limited to its masks: outside them the clip's own picture shows, placed in
/// the frame as Motion's defaults place it. Mask points are frame pixels.
pub(crate) fn apply_masked(img: &mut Image, e: &EffectInstance, cx: &FxCtx) {
    let Some(env) = cx.env else { return apply(img, e, cx) };
    let scale = env.output_scale();
    let original = plain(img, cx, env);
    apply(img, e, cx);
    if let Some(cov) = crate::mask::effect_coverage(&e.masks, cx.t, scale as f32, img.w, img.h) {
        crate::mask::mix(img, &original, &cov);
    }
}

/// The scene of `e` at media time `t` with `clip` on the screen.
pub fn render(clip: &Image, e: &EffectInstance, t: Tick, frame: &Frame) -> Image {
    let mut out = Image::new(frame.w, frame.h);
    if out.w == 0 || out.h == 0 || clip.w == 0 || clip.h == 0 {
        return out;
    }
    let scene = Scene::eval(e, t);
    if let Own::Trouble(why) = &scene.own {
        // never an empty picture: the clip as large as it fits
        imported::report(why);
        let k = (frame.w as f64 / clip.w as f64).min(frame.h as f64 / clip.h as f64);
        let at = Affine::translate(frame.w as f64 / 2.0, frame.h as f64 / 2.0)
            .then_apply(&Affine::scale(k, k))
            .then_apply(&Affine::translate(-(clip.w as f64) / 2.0, -(clip.h as f64) / 2.0));
        return clip.transformed(frame.w, frame.h, &at);
    }
    draw(&mut out, clip, &scene, frame);
    out
}

/// Camera settings, as parameter values (percent and degrees).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shot {
    pub pan_x: f64,
    pub pan_y: f64,
    pub distance: f64,
}

/// Where the camera goes to show `region` of the screen (left, top, right, bottom as fractions of
/// it) as large as `fill` of the frame, keeping the scene's orbit angles and field of view.
pub fn focus(e: &EffectInstance, t: Tick, clip: (usize, usize), frame: &Frame, region: [f32; 4], fill: f32) -> Option<Shot> {
    let scene = Scene::eval(e, t);
    let cam = Camera::new(&CameraParams { roll: 0.0, pan: [0.0; 2], ..scene.camera }, frame.w, frame.h, sane_par(frame.par));
    let at = |u: f32, v: f32| screen_point(&scene, clip, frame, u.clamp(0.0, 1.0) * 2.0 - 1.0, 1.0 - v.clamp(0.0, 1.0) * 2.0);
    let [x0, y0, x1, y1] = region;
    let corners = [at(x0, y0)?, at(x1, y0)?, at(x0, y1)?, at(x1, y1)?];
    let middle = corners.iter().fold(V3::ZERO, |s, c| s + *c * 0.25);
    let half = (scene.camera.fov * 0.5).to_radians().tan() * fill.clamp(0.05, 1.0);
    // far enough that every corner is inside the frame's share
    let distance = corners
        .iter()
        .map(|c| {
            let d = *c - middle;
            (d.dot(cam.right).abs() / (half * frame.aspect())).max(d.dot(cam.up).abs() / half) - c.dot(cam.fwd)
        })
        .fold(0.0, f32::max);
    Some(Shot {
        pan_x: f64::from(middle.dot(cam.right)) * 50.0,
        pan_y: f64::from(middle.dot(cam.up)) * 50.0,
        distance: f64::from(distance / camera::reference_distance()) * 100.0,
    })
}

/// Orbit yaw and pitch from which the camera looks straight at the screen.
pub fn facing(e: &EffectInstance, t: Tick, frame: &Frame) -> [f64; 2] {
    let model = Scene::eval(e, t).place((1, 1), frame).model;
    let n = model.surfaces.get(model.front).map_or(v3(0.0, 0.0, 1.0), |s| s.xf.m[2]);
    [f64::from(n.x.atan2(n.z).to_degrees()), f64::from(n.y.clamp(-1.0, 1.0).asin().to_degrees())]
}

/// Half width and height of the scene's device at 100 % scale, in percent of the frame height.
pub fn half_size(e: &EffectInstance, t: Tick, clip: (usize, usize), frame: &Frame) -> [f64; 2] {
    let scene = Scene::eval(e, t);
    if let Own::Model(m) = &scene.own {
        return m.half_size(frame.aspect()).map(|v| f64::from(v) * 50.0);
    }
    model::half_size(&scene.shape_for(clip, frame), frame.aspect()).map(|v| f64::from(v) * 50.0)
}

fn draw(out: &mut Image, clip: &Image, scene: &Scene, frame: &Frame) {
    let (w, h, par) = (out.w, out.h, sane_par(frame.par));
    let cam = Camera::new(&scene.camera, w, h, par);
    let placed = scene.place((clip.w, clip.h), frame);
    let (model, floor_y) = (&placed.model, placed.floor_y - scene.shadow.gap);
    let rig = Rig::new(&scene.light);

    let mut prims = Prims::default();
    if scene.shadow.reflection > 0.0 && cam.eye.y > floor_y {
        prims.add(&model.mesh, &model.surfaces, &cam, w, h, Some(Mirror(floor_y)));
    }
    prims.add(&model.mesh, &model.surfaces, &cam, w, h, None);
    let bands = prims.bands(h);

    let front = model.surfaces.get(model.front).and_then(|s| match s.kind {
        Kind::Front(f) => Some((f, s)),
        _ => None,
    });
    let own = matches!(scene.own, Own::Model(_));
    if front.is_none() && !own {
        return;
    }
    // a model of the user's own need not have a screen: nothing reads what is worked out for it then
    let (screen, screen_y) = front.map_or(([1.0; 2], 0.0), |(f, _)| (f.screen, f.screen_y));
    let (screen_xf, screen_part) = front.map_or((Xf::IDENTITY, usize::MAX), |(_, s)| (s.xf, s.part));
    let mapping = Mapping::new((clip.w, clip.h), sane_par(frame.clip_par), screen, &scene.content);
    let face_z = model.blocks.get(screen_part).map_or(0.0, |b| b.half.z);
    let on_screen = |u: f32, v: f32| screen_xf.point(v3(u * screen[0], v * screen[1] + screen_y, face_z));
    let minify = if front.is_some() { minification(&cam, &mapping, screen, on_screen) } else { 1.0 };
    let shader = Shader {
        cam,
        rig,
        surfaces: &model.surfaces,
        blocks: &model.blocks,
        paints: &placed.paints,
        shades: model.blocks.iter().map(|b| rig.shade_of(b, rig.penumbra).filter(|_| !own && b.half.x.max(b.half.y) > 0.2)).collect(),
        screen_part,
        body: Material { color: linear(scene.body), rough: scene.rough, metal: scene.metal },
        bezel: linear(scene.bezel_color),
        brightness: scene.brightness,
        reflection: scene.reflection,
        texture: Texture::new(clip, minify),
        mapping,
        glow: mean_color(clip) * scene.brightness,
        floor_y,
        floor_reflection: scene.shadow.reflection,
    };
    let fill = Fill::new(scene.background, w, h, par);
    let shadows = Floor::new(&scene.shadow, floor_y, &rig, &model.blocks);
    let shadows = shadows.is_visible().then_some(&shadows);

    let empty = Vec::new();
    out.px.par_chunks_mut(w * 4 * BAND).enumerate().for_each_init(Band::default, |band, (b, px)| {
        let y0 = b * BAND;
        band.draw(&prims, bands.get(b).unwrap_or(&empty), w, y0, px.len() / (w * 4));
        for (row, line) in px.chunks_exact_mut(w * 4).enumerate() {
            let y = (y0 + row) as f32 + 0.5;
            let (left, across) = (cam.ray(0.0, y), cam.right * (1.0 / cam.fx));
            for (x, o) in line.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let xc = x as f32 + 0.5;
                let behind = || {
                    let c = fill.at(xc, y, hash3(x, y0 + row, 0) - 0.5);
                    let dark = shadows.map_or(0.0, |f| f.shadow(&cam, left + across * xc));
                    let k = 1.0 - dark;
                    [c[0] * k, c[1] * k, c[2] * k, c[3] * k + dark]
                };
                *o = match band.seen(row, x) {
                    Seen::Nothing => behind(),
                    Seen::Face(i) => match prims.list.get(i as usize) {
                        Some(p) if p.mirrored => over(shader.shade(p, xc, y), behind()),
                        Some(p) => shader.shade(p, xc, y),
                        None => behind(),
                    },
                    Seen::Edge(cell) => {
                        let c = edge(&shader, &prims, &cell.id, xc, y);
                        if c[3] < 1.0 { over(c, behind()) } else { c }
                    }
                };
            }
        }
    });
}

/// Stage position of a point of the screen: −1…1 to the right and up.
fn screen_point(scene: &Scene, clip: (usize, usize), frame: &Frame, u: f32, v: f32) -> Option<V3> {
    let model = scene.place(clip, frame).model;
    let s = model.surfaces.get(model.front)?;
    let Kind::Front(f) = s.kind else { return None };
    let z = model.blocks.get(s.part)?.half.z;
    Some(s.xf.point(v3(u * f.screen[0], v * f.screen[1] + f.screen_y, z)))
}

fn over(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    let k = 1.0 - a[3];
    std::array::from_fn(|i| a[i] + b[i] * k)
}

/// Premultiplied mean of what the samples of an edge pixel see. Samples on one surface are shaded
/// together, at their middle.
fn edge(shader: &Shader<'_>, prims: &Prims, ids: &[u32; SAMPLES], x: f32, y: f32) -> [f32; 4] {
    let mut sum = [0.0f32; 4];
    let mut left: [bool; SAMPLES] = std::array::from_fn(|i| ids[i] != 0);
    let prim = |i: usize| prims.list.get(ids[i].wrapping_sub(1) as usize);
    for s in 0..SAMPLES {
        let Some(first) = prim(s).filter(|_| left[s]) else { continue };
        let (mut n, mut mx, mut my) = (0.0f32, 0.0, 0.0);
        let mut group = [false; SAMPLES];
        for i in s..SAMPLES {
            if left[i] && prim(i).is_some_and(|p| p.surface == first.surface && p.mirrored == first.mirrored) {
                (left[i], group[i]) = (false, true);
                n += 1.0;
                mx += SAMPLE_X[i];
                my += SAMPLE_Y[i];
            }
        }
        let (mx, my) = (mx / n, my / n);
        // the face that owns the sample nearest their middle speaks for them
        let near = |i: &usize| (SAMPLE_X[*i] - mx).hypot(SAMPLE_Y[*i] - my);
        let best = (0..SAMPLES).filter(|i| group[*i]).min_by(|a, b| near(a).total_cmp(&near(b))).unwrap_or(s);
        let c = shader.shade(prim(best).unwrap_or(first), x + mx, y + my);
        for k in 0..4 {
            sum[k] += c[k] * n / SAMPLES as f32;
        }
    }
    sum
}

/// The most texels a frame pixel spans across its narrower side, over the visible screen.
fn minification(cam: &Camera, map: &Mapping, half: [f32; 2], on_screen: impl Fn(f32, f32) -> V3) -> f32 {
    const N: i32 = 8;
    let mut most = 1.0f32;
    for i in 0..=N {
        for j in 0..=N {
            let (u, v) = (i as f32 / N as f32 * 2.0 - 1.0, j as f32 / N as f32 * 2.0 - 1.0);
            let e = 1e-2;
            let (Some(p), Some(a), Some(b)) = (cam.project(on_screen(u, v)), cam.project(on_screen(u + e, v)), cam.project(on_screen(u, v + e))) else {
                continue;
            };
            // texels per frame pixel along each screen axis, from how far a small step moves
            let texels = |d: [f32; 2], q: [f32; 2]| {
                let s = map.step(d);
                s[0].hypot(s[1]) / (q[0] - p[0]).hypot(q[1] - p[1]).max(1e-6)
            };
            let (tx, ty) = (texels([e * half[0], 0.0], a), texels([0.0, e * half[1]], b));
            // a very oblique view may still read a level or two up to stay within its texel budget
            most = most.max(tx.min(ty)).max((tx * ty / 3.0).sqrt().min(4096.0));
        }
    }
    most
}

/// Mean straight colour of a picture, from a coarse grid.
fn mean_color(img: &Image) -> V3 {
    const N: usize = 24;
    let mut sum = V3::ZERO;
    for i in 0..N * N {
        let c = img.get((i % N) * img.w / N, (i / N) * img.h / N);
        sum = sum + v3(c[0], c[1], c[2]);
    }
    let m = sum * (1.0 / (N * N) as f32);
    let ok = |x: f32| if x.is_finite() { x.clamp(0.0, 4.0) } else { 0.0 };
    v3(ok(m.x), ok(m.y), ok(m.z))
}
