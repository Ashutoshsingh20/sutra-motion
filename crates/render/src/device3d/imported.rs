//! A model of the user's own in a scene: read by [`super::gltf`], laid out for the renderer, and kept
//! for the next picture.
//!
//! The screen is no new thing: the part of the chosen material that is flat becomes the same glass
//! front the devices have ([`Kind::Front`]), in axes of its own, so fitting and cropping the clip,
//! brightness, reflection and the camera's focus are the ones of every device.

use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::UNIX_EPOCH;

use serde::Serialize;

use super::gltf::{self, Part};
use super::math::{V3, Xf, v3};
use super::mesh::{Face, Mesh};
use super::model::{Block, Front, Kind, Model, Placed, Surface};
use super::screen::halve;
use crate::image::Image;

/// Models that are kept.
const KEPT: usize = 3;
/// The most pixels the pictures of a model may have together before they are made smaller.
const MAX_PIXELS: u64 = 400_000_000;
/// How much of the frame a model fills at 100 %.
const FILL: f32 = 0.72;
/// Slices of the model, from the floor up, that stand for it where it throws its shadow.
const SLICES: usize = 7;
/// How far a triangle may turn away from its screen and still belong to it.
const SCREEN_TURN: f32 = 0.5;

/// A material as the shader takes it.
#[derive(Debug)]
pub struct Paint {
    pub color: V3,
    pub rough: f32,
    pub metal: f32,
    /// The picture and its reduced copies, largest first, in linear light. Empty without one.
    pub levels: Vec<Image>,
    /// The picture is repeated beyond its edges.
    pub tiles: bool,
}

/// What a panel says about a model.
#[derive(Clone, Debug, PartialEq)]
pub struct About {
    /// Names of its materials and how many triangles each has, in the file's order.
    pub materials: Vec<(String, usize)>,
    pub triangles: usize,
    /// What the file has and the scene does not show, in whole sentences.
    pub notes: Vec<&'static str>,
    /// The material that is most likely a screen.
    pub screen: Option<usize>,
}

/// A model that was read, in a box of −1…1 along its longest side.
#[derive(Debug)]
struct Loaded {
    parts: Vec<Part>,
    paints: Arc<Vec<Paint>>,
    about: About,
}

/// A model with its screen chosen, ready to be placed.
#[derive(Debug)]
pub struct Built {
    model: Model,
    paints: Arc<Vec<Paint>>,
    /// Every point, to find where it stands.
    points: Vec<V3>,
    half: [f32; 2],
}

/// The file of a model as it is on the disk. Another stamp is another picture.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize)]
pub struct Stamp {
    pub file: String,
    /// When it was saved, in seconds and nanoseconds since 1970, and its length. `None` when it is
    /// not there.
    state: Option<(u64, u32, u64)>,
}

impl Stamp {
    pub fn of(file: &str) -> Stamp {
        let meta = std::fs::metadata(file.trim()).ok().filter(std::fs::Metadata::is_file);
        let state = meta.map(|m| {
            let saved = m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).unwrap_or_default();
            (saved.as_secs(), saved.subsec_nanos(), m.len())
        });
        Stamp { file: file.to_owned(), state }
    }
    pub fn is_missing(&self) -> bool {
        self.state.is_none()
    }
}

type Outcome = Result<Arc<Loaded>, String>;

struct Entry {
    stamp: Stamp,
    /// `None` while the first who asked for it has it read.
    loaded: Option<Outcome>,
    built: Vec<(Option<usize>, Arc<Built>)>,
}

/// The newest last.
static CACHE: Mutex<Vec<Entry>> = Mutex::new(Vec::new());
/// Somebody finished reading.
static READ: Condvar = Condvar::new();

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn loaded(file: &str) -> Result<(Stamp, Arc<Loaded>), String> {
    let path = Path::new(file.trim());
    if path.as_os_str().is_empty() {
        return Err("No model is chosen yet".into());
    }
    let stamp = Stamp::of(file);
    if stamp.is_missing() {
        return Err(format!("The model “{}” is missing", name_of(path)));
    }
    {
        let mut g = lock(&CACHE);
        while let Some(at) = g.iter().position(|e| e.stamp == stamp) {
            if let Some(l) = g[at].loaded.clone() {
                let e = g.remove(at);
                g.push(e);
                return l.map(|l| (stamp, l));
            }
            // A render thread that waits here does nothing else meanwhile, and who reads needs none of
            // the render threads (`read_apart`), so nobody can wait for themselves.
            g = READ.wait(g).unwrap_or_else(PoisonError::into_inner);
        }
        g.retain(|e| e.loaded.is_none() || e.stamp.file != stamp.file);
        g.push(Entry { stamp: stamp.clone(), loaded: None, built: Vec::new() });
        if g.len() > KEPT
            && let Some(old) = g.iter().position(|e| e.loaded.is_some())
        {
            g.remove(old);
        }
    }
    let l = read_apart(path);
    if let Some(e) = lock(&CACHE).iter_mut().find(|e| e.stamp == stamp) {
        e.loaded = Some(l.clone());
    }
    READ.notify_all();
    l.map(|l| (stamp, l))
}

/// Read a model on a thread and in a pool of its own. In the pool of the render threads its work would
/// be shared out to threads that wait for just this model, or this thread would be handed another
/// picture of the same scene to draw while it waits for its share.
fn read_apart(path: &Path) -> Outcome {
    let bad = |why: &str| format!("“{}” cannot be used. {why}", name_of(path));
    let read = || gltf::load(path).and_then(load).map(Arc::new).map_err(|t| bad(&t.0));
    std::thread::scope(|s| {
        let pool = rayon::ThreadPoolBuilder::new().num_threads(2).thread_name(|_| "model".into()).build();
        let Ok(pool) = pool else { return read() };
        let reader = std::thread::Builder::new().name("model".into()).spawn_scoped(s, move || pool.install(read));
        // a panic ends that thread and is an answer like any other: the others are waiting for one
        reader.map_or_else(|_| Err(bad("There is no thread to read it")), |t| t.join().unwrap_or_else(|_| Err(bad("It could not be read"))))
    })
}

fn name_of(path: &Path) -> String {
    path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned()
}

/// What is in the model `file`, or why it cannot be used, in words.
pub fn about(file: &str) -> Result<About, String> {
    loaded(file).map(|(_, l)| l.about.clone())
}

/// The model `file` with the clip on the material `screen`.
pub fn find(file: &str, screen: Option<usize>) -> Result<Arc<Built>, String> {
    let (stamp, l) = loaded(file)?;
    let mut g = lock(&CACHE);
    let Some(e) = g.iter_mut().find(|e| e.stamp == stamp) else { return Ok(Arc::new(build(&l, screen))) };
    if let Some(b) = e.built.iter().find(|b| b.0 == screen) {
        return Ok(b.1.clone());
    }
    // short work that uses no other thread, so it is done once while the others wait
    let b = Arc::new(build(&l, screen));
    // one with another screen is what the user tried before this one
    e.built.truncate(1);
    e.built.insert(0, (screen, b.clone()));
    Ok(b)
}

fn of(p: [f32; 3]) -> V3 {
    v3(p[0], p[1], p[2])
}

fn load(m: gltf::Model) -> Result<Loaded, gltf::Trouble> {
    let all = || m.parts.iter().flat_map(|p| &p.pos);
    let (mut lo, mut hi) = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
    all().for_each(|p| (0..3).for_each(|i| (lo[i], hi[i]) = (lo[i].min(p[i]), hi[i].max(p[i]))));
    // halves first: the sum of two very large numbers may be too large
    let (middle, half): ([f32; 3], [f32; 3]) = (std::array::from_fn(|i| lo[i] * 0.5 + hi[i] * 0.5), std::array::from_fn(|i| hi[i] * 0.5 - lo[i] * 0.5));
    let most = half.iter().fold(0.0f32, |m, h| m.max(*h));
    if !(most.is_finite() && most > 0.0) {
        return Err(gltf::Trouble("There is nothing to see in it: all of it is in one point".into()));
    }
    let materials = m.materials.len();
    let (mut count, mut tiles) = (vec![0; materials], vec![false; materials]);
    let mut parts = m.parts;
    for p in &mut parts {
        p.pos.iter_mut().for_each(|p| *p = std::array::from_fn(|i| (p[i] - middle[i]) / most));
        count[p.material] += p.idx.len() / 3;
        // an edge that lies on the picture's own edge is no reason to repeat it
        tiles[p.material] |= p.uv.iter().flatten().any(|v| !(-1e-3..=1.001).contains(v));
    }
    let paints = paints(&m.materials, &m.pictures, &count, &tiles)?;
    let about = About {
        triangles: count.iter().sum(),
        screen: likely_screen(&m.materials, &parts),
        materials: m.materials.into_iter().map(|m| m.name).zip(count).collect(),
        notes: m.notes,
    };
    Ok(Loaded { parts, paints: Arc::new(paints), about })
}

/// The materials that are used, with their pictures unpacked.
fn paints(materials: &[gltf::Material], pictures: &[Vec<u8>], count: &[usize], tiles: &[bool]) -> Result<Vec<Paint>, gltf::Trouble> {
    let used = |i: usize| materials.iter().zip(count).any(|(m, n)| *n > 0 && m.color_picture == Some(i));
    // many pictures get less room each: together they stay below 300 MB
    let side = match (0..pictures.len()).filter(|i| used(*i)).count() {
        0..=4 => 2048,
        5..=16 => 1024,
        _ => 512,
    };
    let mut left = MAX_PIXELS;
    let mut open = |i: usize| -> Result<filmcraft_media::still::Raster, gltf::Trouble> {
        let bytes = pictures.get(i).map(Vec::as_slice).unwrap_or_default();
        // PNG and JPEG are what the standard allows; other decoders are not offered a stranger's file
        if !bytes.starts_with(b"\x89PNG") && !bytes.starts_with(b"\xff\xd8") {
            return Err(gltf::Trouble(format!("Picture {} in it is no PNG and no JPEG", i + 1)));
        }
        let r = filmcraft_media::still::decode_raster("picture", bytes).map_err(|e| gltf::Trouble(format!("Picture {} in it cannot be read: {e}", i + 1)))?;
        left = left.checked_sub(u64::from(r.width) * u64::from(r.height)).ok_or_else(|| gltf::Trouble("Its pictures are too large".into()))?;
        if r.width == 0 || r.height == 0 || r.rgba.len() < r.width as usize * r.height as usize * 4 {
            return Err(gltf::Trouble(format!("Picture {} in it is empty", i + 1)));
        }
        Ok(r)
    };
    let mut out: Vec<Paint> = Vec::with_capacity(materials.len());
    for ((m, n), tiles) in materials.iter().zip(count).zip(tiles) {
        let mut p = Paint { color: of(m.color), rough: m.rough, metal: m.metal, levels: Vec::new(), tiles: *tiles };
        if *n > 0 {
            if let Some(i) = m.surface_picture {
                // the average of both: how rough and how metal the whole of it is
                let r = open(i)?;
                let mean = |c: usize| r.rgba.iter().skip(c).step_by(4).map(|v| u64::from(*v)).sum::<u64>() as f32 / (r.rgba.len() / 4) as f32 / 255.0;
                (p.rough, p.metal) = (p.rough * mean(1), p.metal * mean(2));
            }
            if let Some(i) = m.color_picture {
                p.levels = levels(&open(i)?, side);
            }
        }
        p.rough = p.rough.clamp(0.04, 1.0);
        out.push(p);
    }
    Ok(out)
}

/// A picture in linear light, no side longer than `most`, and its halves down to almost nothing.
fn levels(r: &filmcraft_media::still::Raster, most: usize) -> Vec<Image> {
    let linear: [f32; 256] = std::array::from_fn(|i| crate::effects::dec([i as f32 / 255.0; 3])[0]);
    let (w, h) = (r.width as usize, r.height as usize);
    let step = w.max(h).div_ceil(most).max(1);
    let mut img = Image::new(w.div_ceil(step), h.div_ceil(step));
    let row = img.w;
    for (i, o) in img.px.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (x0, y0) = (i % row * step, i / row * step);
        let (mut sum, mut n) = ([0.0f32; 3], 0.0);
        for y in y0..(y0 + step).min(h) {
            for x in x0..(x0 + step).min(w) {
                let p = &r.rgba[(y * w + x) * 4..][..3];
                (0..3).for_each(|k| sum[k] += linear[usize::from(p[k])]);
                n += 1.0;
            }
        }
        *o = [sum[0] / n, sum[1] / n, sum[2] / n, 1.0];
    }
    let mut out = vec![img];
    while let Some(last) = out.last().filter(|l| l.w.min(l.h) >= 4) {
        let next = halve(last);
        out.push(next);
    }
    out
}

/// Twice the area of a triangle, along its normal.
fn spread(p: &Part, t: &[u32; 3]) -> V3 {
    let [a, b, c] = t.map(|i| of(p.pos[i as usize]));
    (b - a).cross(c - a)
}

/// The material called a screen, or else the largest one that is flat, looks at the viewer, and has
/// no picture of its own. A guess the user can change: without any the clip is not seen at all.
fn likely_screen(materials: &[gltf::Material], parts: &[Part]) -> Option<usize> {
    let used = |m: usize| parts.iter().any(|p| p.material == m);
    let called = |m: &gltf::Material| {
        let n = m.name.to_lowercase();
        ["screen", "display"].iter().any(|w| n.contains(w))
    };
    if let Some(m) = (0..materials.len()).find(|m| called(&materials[*m]) && used(*m)) {
        return Some(m);
    }
    let flat = |m: usize| {
        let (mut along, mut all) = (V3::ZERO, 0.0);
        for p in parts.iter().filter(|p| p.material == m) {
            for t in p.idx.as_chunks::<3>().0 {
                let s = spread(p, t);
                (along, all) = (along + s, all + s.len());
            }
        }
        (all > 0.05 && along.len() > all * 0.98 && along.z > all * 0.5).then_some((m, all))
    };
    (0..materials.len()).filter(|m| materials[*m].color_picture.is_none()).filter_map(flat).max_by(|a, b| a.1.total_cmp(&b.1)).map(|m| m.0)
}

/// Where the clip is shown: the axes of the screen (right, up, out of it) at its middle, its half size,
/// and the number of its material.
struct Pane {
    xf: Xf,
    half: [f32; 2],
    material: usize,
}

impl Pane {
    /// The flat part of `material`, upright as the model stands.
    fn find(parts: &[Part], material: usize) -> Option<Pane> {
        let own = || parts.iter().filter(|p| p.material == material);
        let mut out = V3::ZERO;
        own().for_each(|p| p.idx.as_chunks::<3>().0.iter().for_each(|t| out = out + spread(p, t)));
        // what looks every way alike shows the clip to the viewer
        let n = if out.len() > 1e-6 { out.unit() } else { v3(0.0, 0.0, 1.0) };
        // a screen that lies on its back has its upper edge away from the viewer
        let up = if n.y.abs() < 0.95 { v3(0.0, 1.0, 0.0) } else { v3(0.0, 0.0, -n.y.signum()) };
        let up = (up - n * n.dot(up)).unit();
        let right = up.cross(n);
        let (mut lo, mut hi) = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
        for p in own() {
            for t in p.idx.as_chunks::<3>().0.iter().filter(|t| on(spread(p, t), n)) {
                for i in t {
                    let q = of(p.pos[*i as usize]);
                    for (k, v) in [q.dot(right), q.dot(up), q.dot(n)].into_iter().enumerate() {
                        (lo[k], hi[k]) = (lo[k].min(v), hi[k].max(v));
                    }
                }
            }
        }
        let half = [(hi[0] - lo[0]) * 0.5, (hi[1] - lo[1]) * 0.5];
        // the picture lies on the part that is nearest to who looks at it
        let at = right * ((lo[0] + hi[0]) * 0.5) + up * ((lo[1] + hi[1]) * 0.5) + n * hi[2];
        (half[0] > 1e-4 && half[1] > 1e-4).then_some(Pane { xf: Xf::axes(right, up, n, at), half, material })
    }
}

/// Whether a triangle looks the way its screen does.
fn on(spread: V3, n: V3) -> bool {
    spread.dot(n) > spread.len() * SCREEN_TURN
}

fn build(l: &Loaded, screen: Option<usize>) -> Built {
    let pane = screen.and_then(|m| Pane::find(&l.parts, m));
    let mut mesh = Mesh::default();
    // one surface for each material, and the screen last
    let mut surfaces: Vec<Surface> = (0..l.paints.len()).map(|i| Surface { kind: Kind::Paint(i), xf: Xf::IDENTITY, part: usize::MAX }).collect();
    let front = surfaces.len();
    let mut blocks = Vec::new();
    if let Some(p) = &pane {
        // a hair more than the triangles, or their edges would show what is under the glass
        let half = p.half.map(|h| h * 1.004);
        let glass = Front { glass: half, glass_r: 0.0, screen: half, screen_r: 0.0, screen_y: 0.0, camera: None };
        surfaces.push(Surface { kind: Kind::Front(glass), xf: p.xf, part: 0 });
        blocks.push(Block { xf: p.xf, half: v3(p.half[0], p.half[1], 0.0), radius: 0.0 });
    }
    for p in &l.parts {
        let pane = pane.as_ref().filter(|s| s.material == p.material);
        let first = mesh.pos.len() as u32;
        mesh.pos.extend(p.pos.iter().map(|q| of(*q)));
        mesh.nrm.extend(p.nrm.iter().map(|n| of(*n)));
        let uv = p.uv.iter().copied().chain(std::iter::repeat([0.0; 2]));
        mesh.uv.extend(uv.take(p.pos.len()));
        for t in p.idx.as_chunks::<3>().0 {
            let on_screen = pane.filter(|s| on(spread(p, t), s.xf.m[2]));
            let at = mesh.idx.len() as u32;
            if let Some(s) = on_screen {
                // the screen's points are in its own axes
                let own = mesh.pos.len() as u32;
                mesh.pos.extend(t.map(|i| s.xf.point_inv(of(p.pos[i as usize]))));
                mesh.nrm.extend(t.map(|i| s.xf.dir_inv(of(p.nrm[i as usize]))));
                mesh.uv.extend([[0.0; 2]; 3]);
                mesh.idx.extend([own, own + 1, own + 2]);
            } else {
                mesh.idx.extend(t.map(|i| i + first));
            }
            let surface = if on_screen.is_some() { front } else { p.material };
            mesh.faces.push(Face { first: at, count: 3, surface: surface as u32, flat: false });
        }
    }
    blocks.extend(slices(&l.parts));
    let points: Vec<V3> = l.parts.iter().flat_map(|p| p.pos.iter().map(|q| of(*q))).collect();
    let reach = |f: fn(&V3) -> f32| points.iter().fold(0.0f32, |m, p| m.max(f(p)));
    // turned about itself it stays in the frame, and what is nearer to the camera is larger
    let half = [reach(|p| p.x.hypot(p.z)), reach(|p| p.y.abs() + p.z.abs() * 0.4)];
    let front = if pane.is_some() { front } else { usize::MAX };
    Built { model: Model { mesh: Arc::new(mesh), surfaces, blocks, front }, paints: l.paints.clone(), points, half }
}

/// The model as boxes lying on each other. One box round all of it would do for a phone, and give a
/// ball or a chair the shadow of a crate.
fn slices(parts: &[Part]) -> Vec<Block> {
    #[derive(Clone, Copy)]
    struct Slice {
        y: [f32; 2],
        lo: [f32; 2],
        hi: [f32; 2],
    }
    let all = || parts.iter().flat_map(|p| &p.pos);
    let (bottom, top) = all().fold((f32::INFINITY, f32::NEG_INFINITY), |(a, b), p| (a.min(p[1]), b.max(p[1])));
    let high = ((top - bottom) / SLICES as f32).max(1e-5);
    let empty = |i: usize| Slice { y: [bottom + i as f32 * high, bottom + (i + 1) as f32 * high], lo: [f32::INFINITY; 2], hi: [f32::NEG_INFINITY; 2] };
    let mut list: Vec<Slice> = (0..SLICES).map(empty).collect();
    let add = |s: &mut Slice, x: f32, z: f32| {
        (s.lo, s.hi) = ([s.lo[0].min(x), s.lo[1].min(z)], [s.hi[0].max(x), s.hi[1].max(z)]);
    };
    for p in parts {
        for t in p.idx.as_chunks::<3>().0 {
            let q = t.map(|i| p.pos[i as usize]);
            for (a, b) in [(q[0], q[1]), (q[1], q[2]), (q[2], q[0])] {
                let (a, b) = if a[1] <= b[1] { (a, b) } else { (b, a) };
                let at = |y: f32| ((y - bottom) / high).floor().clamp(0.0, (SLICES - 1) as f32) as usize;
                // the piece of this edge that is in each slice
                for s in &mut list[at(a[1])..=at(b[1])] {
                    let k = |y: f32| if b[1] > a[1] { ((y - a[1]) / (b[1] - a[1])).clamp(0.0, 1.0) } else { 0.0 };
                    for k in [k(s.y[0]), if b[1] > a[1] { k(s.y[1]) } else { 1.0 }] {
                        add(s, a[0] + (b[0] - a[0]) * k, a[2] + (b[2] - a[2]) * k);
                    }
                }
            }
        }
    }
    // slices of nearly one size are one box
    let mut joined: Vec<Slice> = Vec::new();
    for s in list.into_iter().filter(|s| s.lo[0] <= s.hi[0]) {
        let same = |a: &Slice| (0..2).all(|k| (a.lo[k] - s.lo[k]).abs() < 0.04 && (a.hi[k] - s.hi[k]).abs() < 0.04);
        match joined.last_mut().filter(|a| same(a) && (a.y[1] - s.y[0]).abs() < high * 0.5) {
            Some(a) => {
                (0..2).for_each(|k| (a.lo[k], a.hi[k]) = (a.lo[k].min(s.lo[k]), a.hi[k].max(s.hi[k])));
                a.y[1] = s.y[1];
            }
            None => joined.push(s),
        }
    }
    joined
        .iter()
        .map(|s| {
            // a slice with nothing in its corners is round: a square of the same area, rounded off
            let (c, h) = ([(s.lo[0] + s.hi[0]) * 0.5, (s.lo[1] + s.hi[1]) * 0.5], [(s.hi[0] - s.lo[0]) * 0.5, (s.hi[1] - s.lo[1]) * 0.5]);
            let corner = |p: &&[f32; 3]| (s.y[0]..=s.y[1]).contains(&p[1]) && (p[0] - c[0]).abs() > h[0] * 0.8 && (p[2] - c[1]).abs() > h[1] * 0.8;
            let round = h[0] > 1e-3 && h[1] > 1e-3 && all().filter(corner).count() == 0 && all().any(|p| (s.y[0]..=s.y[1]).contains(&p[1]));
            let k = if round { 0.886 } else { 1.0 };
            let h = [(h[0] * k).max(1e-4), ((s.y[1] - s.y[0]) * 0.5).max(1e-4), (h[1] * k).max(1e-4)];
            let at = v3(c[0], (s.y[0] + s.y[1]) * 0.5, c[1]);
            let (x, y, z) = (v3(1.0, 0.0, 0.0), v3(0.0, 1.0, 0.0), v3(0.0, 0.0, 1.0));
            // the plate that casts the shadow is the thinnest side; light comes from above, so what is
            // about as low as it is thin lies flat
            let (xf, half) = if h[1] <= h[0].min(h[2]) * 1.5 {
                (Xf::axes(x, z * -1.0, y, at), v3(h[0], h[2], h[1]))
            } else if h[2] <= h[0] {
                (Xf::axes(x, y, z, at), v3(h[0], h[1], h[2]))
            } else {
                (Xf::axes(z * -1.0, y, x, at), v3(h[2], h[1], h[0]))
            };
            Block { xf, half, radius: half.x.min(half.y) * if round { 0.95 } else { 0.05 } }
        })
        .collect()
}

impl Built {
    /// Tells two readings of the same file apart.
    #[cfg(test)]
    pub fn read_as(&self) -> usize {
        Arc::as_ptr(&self.paints) as usize
    }

    fn fit(&self, frame_aspect: f32) -> f32 {
        FILL * (1.0 / self.half[1].max(1e-3)).min(frame_aspect / self.half[0].max(1e-3))
    }

    /// Half width and height at 100 % scale, in stage units.
    pub fn half_size(&self, frame_aspect: f32) -> [f32; 2] {
        self.half.map(|v| v * self.fit(frame_aspect))
    }

    /// Put it on the stage, as [`super::model::build`] does with a device.
    pub fn place(&self, frame_aspect: f32, scale: f32, turn: &Xf, pos: V3) -> Placed {
        let rest = turn.after(&Xf::scale(self.fit(frame_aspect) * scale));
        let place = Xf::translate(pos).after(&rest);
        let floor_y = self.points.iter().fold(f32::INFINITY, |m, p| m.min(rest.point(*p).y));
        let mut model = self.model.clone();
        model.surfaces.iter_mut().for_each(|s| s.xf = place.after(&s.xf));
        model.blocks.iter_mut().for_each(|b| b.xf = place.after(&b.xf));
        Placed { model, floor_y: if floor_y.is_finite() { floor_y } else { -1.0 }, paints: self.paints.clone() }
    }
}

// ------------------------------------------------------------------------------------- trouble

/// Models that could not be drawn since the program started, with the number of the last report.
static TROUBLES: Mutex<Vec<(String, u64)>> = Mutex::new(Vec::new());

/// A picture was made without its model, because of `why`.
pub(super) fn report(why: &str) {
    let mut g = lock(&TROUBLES);
    let serial = g.iter().map(|t| t.1).max().unwrap_or(0) + 1;
    match g.iter_mut().find(|t| t.0 == why) {
        Some(t) => t.1 = serial,
        None => {
            log::warn!("3D scene: {why}");
            g.push((why.to_owned(), serial));
        }
    }
}

/// What went wrong since the report `since`, and the number of the newest one.
pub fn troubles(since: u64) -> (Vec<String>, u64) {
    let g = lock(&TROUBLES);
    (g.iter().filter(|t| t.1 > since).map(|t| t.0.clone()).collect(), g.iter().map(|t| t.1).max().unwrap_or(0))
}
