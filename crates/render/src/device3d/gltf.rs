//! Reading 3D models: glTF 2.0, as one `.glb` file or a `.gltf` with the files it names.
//!
//! What a still object needs is read: triangles where the nodes put them, their normals and texture
//! positions, and the base colour, metal and roughness of their materials. What is left out is said
//! in [`Model::notes`]. A file may come from anywhere: every number in it is checked before it is
//! used, no memory is asked for that the file does not pay for, and it can only name files in its own
//! folder or below.

use std::path::{Component, Path, PathBuf};

use serde_json::Value;

/// The most bytes of a model with everything it names, pictures counted as often as they are used.
const BUDGET: usize = 512 << 20;
/// The most values in its description. Text is cheap, but a short number becomes 32 bytes.
const MAX_VALUES: usize = 4_000_000;
/// The most triangles that can be drawn in a reasonable time, and the points for them.
pub const MAX_TRIANGLES: usize = 300_000;
const MAX_POINTS: usize = MAX_TRIANGLES * 3;
const MAX_NODES: usize = 100_000;
const MAX_DEPTH: usize = 64;
pub const MAX_PICTURES: usize = 64;
const MAX_MATERIALS: usize = 1_000;
/// Extensions a file may demand: what they change is understood here.
const KNOWN: [&str; 1] = ["KHR_mesh_quantization"];

/// Why a model cannot be used, as a sentence without its full stop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trouble(pub String);

type Read<T> = Result<T, Trouble>;

fn no<T>(why: impl Into<String>) -> Read<T> {
    Err(Trouble(why.into()))
}

const DAMAGED: &str = "It is damaged: it points at data it does not have";

fn damaged() -> Trouble {
    Trouble(DAMAGED.into())
}

#[derive(Clone, Debug, PartialEq)]
pub struct Material {
    pub name: String,
    /// Linear light.
    pub color: [f32; 3],
    pub metal: f32,
    pub rough: f32,
    /// Numbers in [`Model::pictures`]: the colour, and roughness (green) with metal (blue).
    pub color_picture: Option<usize>,
    pub surface_picture: Option<usize>,
}

/// Triangles of one material, in the model's own axes: y is up, +z towards the viewer.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Part {
    pub material: usize,
    pub pos: Vec<[f32; 3]>,
    pub nrm: Vec<[f32; 3]>,
    /// Positions in the pictures, from the top left corner. Empty without any.
    pub uv: Vec<[f32; 2]>,
    /// Three for each triangle, counter-clockwise seen from outside.
    pub idx: Vec<u32>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Model {
    pub parts: Vec<Part>,
    pub materials: Vec<Material>,
    /// Still packed as PNG or JPEG.
    pub pictures: Vec<Vec<u8>>,
    /// What the file has and the scene does not show, in whole sentences.
    pub notes: Vec<&'static str>,
}

#[cfg(test)]
impl Model {
    pub fn triangles(&self) -> usize {
        self.parts.iter().map(|p| p.idx.len() / 3).sum()
    }
}

/// Fetches a file that a model names. The second number is the most bytes it may have.
type Fetch<'a> = &'a dyn Fn(&str, usize) -> Read<Vec<u8>>;

/// Read the model at `path` with the files it names.
pub fn load(path: &Path) -> Read<Model> {
    let bytes = file(path, BUDGET)?;
    let dir = path.parent().map(Path::to_owned).unwrap_or_default();
    read(&bytes, &|name, most| file(&beside(&dir, name)?, most))
}

fn file(path: &Path, most: usize) -> Read<Vec<u8>> {
    use std::io::Read as _;
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let Ok(f) = std::fs::File::open(path) else { return no(format!("The file “{name}” is missing or cannot be opened")) };
    // what is no plain file (a pipe, a device) may never end
    if !f.metadata().is_ok_and(|m| m.is_file()) {
        return no(format!("“{name}” is not a file"));
    }
    let mut out = Vec::new();
    // one byte more than allowed tells a file that is too large from one that just fits, also when
    // it grows meanwhile
    match f.take(most as u64 + 1).read_to_end(&mut out) {
        Ok(_) if out.len() > most => no(format!("It is larger than {} MB with everything in it", BUDGET >> 20)),
        Ok(_) => Ok(out),
        Err(e) => no(format!("“{name}” could not be read: {e}")),
    }
}

/// The file a model names. It has to be in the model's own folder or below, also when the way there
/// goes over links: a model from somewhere else must not make this program open any file it likes.
fn beside(dir: &Path, name: &str) -> Read<PathBuf> {
    let mut plain = Vec::with_capacity(name.len());
    let mut b = name.bytes();
    while let Some(c) = b.next() {
        let hex = |x: Option<u8>| x.and_then(|x| (x as char).to_digit(16));
        plain.push(if c == b'%' { hex(b.next()).zip(hex(b.next())).map_or(b'?', |(a, b)| (a * 16 + b) as u8) } else { c });
    }
    let name = String::from_utf8_lossy(&plain).into_owned();
    let outside = || Trouble(format!("It needs “{name}”, which is not in its own folder"));
    let own = |c: Component| matches!(c, Component::Normal(_) | Component::CurDir);
    if name.contains("://") || name.contains('\0') || !Path::new(&name).components().all(own) {
        return Err(outside());
    }
    let there = dir.join(&name);
    // a file that is not there has no real place; opening it says so
    if let (Ok(real), Ok(home)) = (there.canonicalize(), if dir.as_os_str().is_empty() { Path::new(".") } else { dir }.canonicalize())
        && !real.starts_with(home)
    {
        return Err(outside());
    }
    Ok(there)
}

/// Read a model from its bytes.
fn read(bytes: &[u8], fetch: Fetch) -> Read<Model> {
    let (json, own) = split(bytes)?;
    if json.iter().filter(|b| **b == b',').count() > MAX_VALUES {
        return no("Its description is too large");
    }
    let doc: Value = serde_json::from_slice(json).or_else(|_| no("It is not a glTF model, or it is damaged"))?;
    let version = doc.pointer("/asset/version").and_then(Value::as_str).unwrap_or_default();
    if !version.starts_with("2.") {
        return no(if version.is_empty() { "It is not a glTF model".into() } else { format!("It is a glTF {} model; version 2.0 is needed", short(version)) });
    }
    if let Some(e) = list(&doc, "extensionsRequired").iter().filter_map(Value::as_str).find(|e| !KNOWN.contains(e)) {
        return no(match e {
            "KHR_draco_mesh_compression" | "EXT_meshopt_compression" => {
                format!("Its shapes are compressed ({e}), which is not supported. Export it without compression")
            }
            "KHR_texture_basisu" | "EXT_texture_webp" => {
                format!("Its pictures are packed in a way that is not supported ({e}). Export it with PNG or JPEG pictures")
            }
            _ => format!("It needs {}, which is not supported", short(e)),
        });
    }
    let mut r = Reader {
        doc: &doc,
        buffers: Vec::new(),
        model: Model::default(),
        left: BUDGET.saturating_sub(bytes.len()),
        triangles: 0,
        points: 0,
        nodes: 0,
        two_sided: Vec::new(),
    };
    r.buffers(own, fetch)?;
    r.pictures(fetch)?;
    r.materials();
    r.scene()?;
    if r.model.parts.is_empty() {
        return no("There is nothing to see in it: it has no triangles");
    }
    r.notes();
    Ok(r.model)
}

/// Text of a file in a message: not a whole page of it.
fn short(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).take(60).collect()
}

/// The JSON and the binary part of a `.glb`; a `.gltf` is all JSON.
fn split(bytes: &[u8]) -> Read<(&[u8], Option<&[u8]>)> {
    if !bytes.starts_with(b"glTF") {
        return Ok((bytes, None));
    }
    let word = |at: usize| bytes.get(at..at.checked_add(4)?).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize);
    let cut = || Trouble("The file is cut short".into());
    if word(4).ok_or_else(cut)? != 2 {
        return no("It is a glTF file of another version; 2.0 is needed");
    }
    let (mut at, mut json, mut own) = (12usize, None, None);
    while at < bytes.len() && (json.is_none() || own.is_none()) {
        let (Some(size), Some(kind)) = (word(at), word(at + 4)) else { return Err(cut()) };
        let end = (at + 8).checked_add(size).ok_or_else(cut)?;
        let data = bytes.get(at + 8..end).ok_or_else(cut)?;
        match kind {
            0x4E4F_534A if json.is_none() => json = Some(data),
            0x004E_4942 if own.is_none() => own = Some(data),
            _ => {}
        }
        at = end;
    }
    Ok((json.ok_or_else(cut)?, own))
}

fn list<'a>(v: &'a Value, name: &str) -> &'a [Value] {
    v.get(name).and_then(Value::as_array).map_or(&[], Vec::as_slice)
}
fn index(v: &Value) -> Option<usize> {
    v.as_u64().and_then(|n| usize::try_from(n).ok())
}
fn number(v: &Value, name: &str) -> Option<usize> {
    index(v.get(name)?)
}
fn numbers<const N: usize>(v: &Value, name: &str) -> Option<[f32; N]> {
    let l = list(v, name);
    if l.len() != N {
        return None;
    }
    let l: Vec<f32> = l.iter().filter_map(Value::as_f64).map(|x| x as f32).filter(|x| x.is_finite()).collect();
    l.try_into().ok()
}
fn share(v: &Value, name: &str, none: f32) -> f32 {
    v.get(name).and_then(Value::as_f64).map_or(none, |x| x as f32).clamp(0.0, 1.0)
}

/// `data:…;base64,…`
fn data_uri(uri: &str) -> Option<Read<Vec<u8>>> {
    let rest = uri.strip_prefix("data:")?;
    let Some((_, text)) = rest.split_once(";base64,") else { return Some(no("Data inside it is written in a way that is not supported")) };
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let (mut bits, mut n) = (0u32, 0);
    for c in text.bytes().filter(|c| !c.is_ascii_whitespace() && *c != b'=') {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return Some(no("Data inside it is damaged")),
        };
        (bits, n) = ((bits << 6 | u32::from(v)) & 0xff_ffff, n + 6);
        if n >= 8 {
            n -= 8;
            out.push((bits >> n) as u8);
        }
    }
    Some(Ok(out))
}

/// A turn, size and position, by columns.
type Matrix = [[f32; 4]; 4];
const STILL: Matrix = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]];

fn times(a: &Matrix, b: &Matrix) -> Matrix {
    std::array::from_fn(|c| std::array::from_fn(|r| (0..4).map(|k| a[k][r] * b[c][k]).sum()))
}
fn point(m: &Matrix, p: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|r| m[0][r] * p[0] + m[1][r] * p[1] + m[2][r] * p[2] + m[3][r])
}
/// What turns normals: the cofactors of `m`, which stay right under uneven sizes. The second value
/// says that `m` mirrors.
fn normals(m: &Matrix) -> ([[f32; 3]; 3], bool) {
    let c = |a: usize, b: usize| [m[a][1] * m[b][2] - m[a][2] * m[b][1], m[a][2] * m[b][0] - m[a][0] * m[b][2], m[a][0] * m[b][1] - m[a][1] * m[b][0]];
    let k = [c(1, 2), c(2, 0), c(0, 1)];
    let det = m[0][0] * k[0][0] + m[0][1] * k[0][1] + m[0][2] * k[0][2];
    (k, det < 0.0)
}
fn unit(v: [f32; 3]) -> Option<[f32; 3]> {
    // the largest part first, so that very small and very large ones neither vanish nor overflow
    let most = v.iter().fold(0.0f32, |m, x| m.max(x.abs()));
    let v = v.map(|x| x / most);
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    (most > 0.0 && l.is_finite() && l > 0.0).then(|| v.map(|x| x / l))
}

fn placed(node: &Value) -> Matrix {
    if let Some(m) = numbers::<16>(node, "matrix") {
        return std::array::from_fn(|c| std::array::from_fn(|r| m[c * 4 + r]));
    }
    let t = numbers::<3>(node, "translation").unwrap_or_default();
    let s = numbers::<3>(node, "scale").unwrap_or([1.0; 3]);
    let q = numbers::<4>(node, "rotation").unwrap_or([0.0, 0.0, 0.0, 1.0]);
    let l = q.iter().map(|v| v * v).sum::<f32>().sqrt();
    let [x, y, z, w] = if l.is_finite() && l > 1e-12 { q.map(|v| v / l) } else { [0.0, 0.0, 0.0, 1.0] };
    let turn = [
        [1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y + z * w), 2.0 * (x * z - y * w)],
        [2.0 * (x * y - z * w), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z + x * w)],
        [2.0 * (x * z + y * w), 2.0 * (y * z - x * w), 1.0 - 2.0 * (x * x + y * y)],
    ];
    let column = |i: usize| [turn[i][0] * s[i], turn[i][1] * s[i], turn[i][2] * s[i], 0.0];
    [column(0), column(1), column(2), [t[0], t[1], t[2], 1.0]]
}

struct Reader<'a> {
    doc: &'a Value,
    buffers: Vec<Vec<u8>>,
    model: Model,
    /// Bytes of the budget nobody has taken.
    left: usize,
    triangles: usize,
    points: usize,
    nodes: usize,
    /// By material: its triangles are seen from both sides.
    two_sided: Vec<bool>,
}

impl<'a> Reader<'a> {
    /// Take the bytes at `uri` out of the budget.
    fn fetch(&mut self, uri: &str, fetch: Fetch) -> Read<Vec<u8>> {
        let data = data_uri(uri).unwrap_or_else(|| fetch(uri, self.left))?;
        self.spend(data.len())?;
        Ok(data)
    }
    fn spend(&mut self, n: usize) -> Read<()> {
        self.left = self.left.checked_sub(n).ok_or_else(|| Trouble(format!("It is larger than {} MB with everything in it", BUDGET >> 20)))?;
        Ok(())
    }

    fn buffers(&mut self, own: Option<&[u8]>, fetch: Fetch) -> Read<()> {
        let doc = self.doc;
        for (i, b) in list(doc, "buffers").iter().enumerate() {
            let data = match b.get("uri").and_then(Value::as_str) {
                Some(uri) => self.fetch(uri, fetch)?,
                None if i == 0 => own.map(<[u8]>::to_vec).ok_or_else(damaged)?,
                None => return Err(damaged()),
            };
            if number(b, "byteLength").is_none_or(|n| n > data.len()) {
                return Err(damaged());
            }
            self.buffers.push(data);
        }
        Ok(())
    }

    /// The bytes of a buffer view and the distance between its elements, if it says one.
    fn view(&self, i: usize) -> Option<(&[u8], Option<usize>)> {
        let v = list(self.doc, "bufferViews").get(i)?;
        let (at, n) = (number(v, "byteOffset").unwrap_or(0), number(v, "byteLength")?);
        let data = self.buffers.get(number(v, "buffer")?)?.get(at..at.checked_add(n)?)?;
        Some((data, number(v, "byteStride")))
    }

    /// The numbers of an accessor, `N` for each element. Whole numbers that stand for parts of one
    /// are turned into them.
    fn values<const N: usize>(&self, i: usize) -> Read<Vec<[f64; N]>> {
        let a = list(self.doc, "accessors").get(i).ok_or_else(damaged)?;
        if a.get("sparse").is_some() {
            return no("Its shapes are stored as changes to other shapes (sparse accessors), which is not supported");
        }
        let kind = ["", "SCALAR", "VEC2", "VEC3", "VEC4"][N.min(4)];
        if a.get("type").and_then(Value::as_str) != Some(kind) {
            return Err(damaged());
        }
        let count = number(a, "count").ok_or_else(damaged)?;
        let code = number(a, "componentType").ok_or_else(damaged)?;
        let size = match code {
            5120 | 5121 => 1,
            5122 | 5123 => 2,
            5125 | 5126 => 4,
            _ => return Err(damaged()),
        };
        if count > MAX_POINTS {
            return too_many();
        }
        let (data, stride) = self.view(number(a, "bufferView").ok_or_else(damaged)?).ok_or_else(damaged)?;
        let data = data.get(number(a, "byteOffset").unwrap_or(0)..).ok_or_else(damaged)?;
        let step = stride.unwrap_or(size * N).max(size * N);
        // all of it has to be there before any memory is asked for
        let need = count.checked_sub(1).map_or(Some(0), |n| n.checked_mul(step)?.checked_add(size * N));
        if need.is_none_or(|n| n > data.len()) {
            return Err(damaged());
        }
        let part = a.get("normalized").and_then(Value::as_bool).unwrap_or(false);
        let one = |b: &[u8]| -> f64 {
            let (v, most) = match code {
                5120 => (f64::from(b[0] as i8), 127.0),
                5121 => (f64::from(b[0]), 255.0),
                5122 => (f64::from(i16::from_le_bytes([b[0], b[1]])), 32_767.0),
                5123 => (f64::from(u16::from_le_bytes([b[0], b[1]])), 65_535.0),
                5125 => (f64::from(u32::from_le_bytes([b[0], b[1], b[2], b[3]])), 1.0),
                _ => (f64::from(f32::from_le_bytes([b[0], b[1], b[2], b[3]])), 1.0),
            };
            if part { (v / most).max(-1.0) } else { v }
        };
        Ok((0..count).map(|e| std::array::from_fn(|c| one(&data[e * step + c * size..][..size]))).collect())
    }

    fn pictures(&mut self, fetch: Fetch) -> Read<()> {
        let doc = self.doc;
        let images = list(doc, "images");
        if images.len() > MAX_PICTURES {
            return no(format!("It has more than {MAX_PICTURES} pictures"));
        }
        for i in images {
            let data = match i.get("uri").and_then(Value::as_str) {
                Some(uri) => self.fetch(uri, fetch)?,
                None => {
                    // many pictures may be the same bytes: each copy is paid for before it is made
                    let at = number(i, "bufferView").ok_or_else(damaged)?;
                    self.spend(self.view(at).ok_or_else(damaged)?.0.len())?;
                    self.view(at).ok_or_else(damaged)?.0.to_vec()
                }
            };
            self.model.pictures.push(data);
        }
        Ok(())
    }

    fn materials(&mut self) {
        let doc = self.doc;
        let pictures = self.model.pictures.len();
        let picture = |m: &Value, name: &str| {
            let t = list(doc, "textures").get(number(m.get(name)?, "index")?)?;
            number(t, "source").filter(|i| *i < pictures)
        };
        for (i, m) in list(doc, "materials").iter().enumerate().take(MAX_MATERIALS) {
            let p = m.get("pbrMetallicRoughness").unwrap_or(&Value::Null);
            let name = m.get("name").and_then(Value::as_str).map(short).filter(|n| !n.trim().is_empty());
            let [r, g, b, _] = numbers::<4>(p, "baseColorFactor").unwrap_or([1.0; 4]).map(|c| c.clamp(0.0, 1.0));
            self.model.materials.push(Material {
                name: name.unwrap_or_else(|| format!("Material {}", i + 1)),
                color: [r, g, b],
                metal: share(p, "metallicFactor", 1.0),
                rough: share(p, "roughnessFactor", 1.0),
                color_picture: picture(p, "baseColorTexture"),
                surface_picture: picture(p, "metallicRoughnessTexture"),
            });
            self.two_sided.push(m.get("doubleSided").and_then(Value::as_bool).unwrap_or(false));
        }
    }

    /// The number of the material of a part; one is made for parts without any.
    fn material(&mut self, p: &Value) -> usize {
        const PLAIN: &str = "No Material";
        let named = self.two_sided.len();
        if let Some(m) = number(p, "material").filter(|m| *m < named) {
            return m;
        }
        if self.model.materials.len() == named {
            // the standard's own default is fully metal, which shows as nearly black in a plain room
            self.model.materials.push(Material { name: PLAIN.into(), color: [0.6; 3], metal: 0.0, rough: 0.5, color_picture: None, surface_picture: None });
        }
        named
    }

    fn scene(&mut self) -> Read<()> {
        let doc = self.doc;
        let roots: Vec<usize> = match list(doc, "scenes").get(number(doc, "scene").unwrap_or(0)) {
            Some(s) => list(s, "nodes").iter().filter_map(index).collect(),
            // without a scene, everything that is in nothing else
            None => {
                let nodes = list(doc, "nodes");
                let inside: std::collections::HashSet<usize> = nodes.iter().flat_map(|n| list(n, "children")).filter_map(index).collect();
                (0..nodes.len()).filter(|i| !inside.contains(i)).collect()
            }
        };
        roots.into_iter().try_for_each(|n| self.node(n, &STILL, 0))
    }

    fn node(&mut self, i: usize, above: &Matrix, depth: usize) -> Read<()> {
        self.nodes += 1;
        // one inside itself would never end
        if depth > MAX_DEPTH || self.nodes > MAX_NODES {
            return no("It is damaged: its parts are nested without end");
        }
        let n = list(self.doc, "nodes").get(i).ok_or_else(damaged)?;
        let at = times(above, &placed(n));
        if let Some(m) = number(n, "mesh") {
            let mesh = list(self.doc, "meshes").get(m).ok_or_else(damaged)?;
            for p in list(mesh, "primitives") {
                self.part(p, &at)?;
            }
        }
        list(n, "children").iter().filter_map(index).try_for_each(|c| self.node(c, &at, depth + 1))
    }

    fn part(&mut self, p: &'a Value, at: &Matrix) -> Read<()> {
        let mode = number(p, "mode").unwrap_or(4);
        let attributes = p.get("attributes").unwrap_or(&Value::Null);
        // points and lines have no surface
        let (4..=6, Some(pos)) = (mode, number(attributes, "POSITION")) else { return Ok(()) };
        let pos: Vec<[f32; 3]> = self.values::<3>(pos)?.into_iter().map(|v| point(at, v.map(|x| x as f32))).collect();
        // counted before anything else, so that a part without triangles is not free
        self.points += pos.len();
        if self.points > MAX_POINTS {
            return too_many();
        }
        if pos.iter().flatten().any(|x| !x.is_finite()) {
            return no("It is damaged: some of its points are nowhere");
        }
        let raw: Vec<u32> = match number(p, "indices") {
            Some(i) => self.values::<1>(i)?.into_iter().map(|[v]| v as u32).collect(),
            None => (0..pos.len() as u32).collect(),
        };
        if raw.iter().any(|i| *i as usize >= pos.len()) {
            return Err(damaged());
        }
        let (turn, mirrors) = normals(at);
        let mut idx: Vec<u32> = match mode {
            4 => raw.as_chunks::<3>().0.concat(),
            // a strip: every other triangle runs the other way round
            5 => raw.windows(3).enumerate().flat_map(|(n, t)| if n % 2 == 0 { [t[0], t[1], t[2]] } else { [t[1], t[0], t[2]] }).collect(),
            _ => raw.get(1..).unwrap_or(&[]).windows(2).flat_map(|t| [raw[0], t[0], t[1]]).collect(),
        };
        if idx.is_empty() {
            return Ok(());
        }
        // a mirrored part shows its insides unless its triangles are turned over
        if mirrors {
            idx.as_chunks_mut::<3>().0.iter_mut().for_each(|t| t.swap(1, 2));
        }
        let material = self.material(p);
        let both = self.two_sided.get(material).copied().unwrap_or(false);
        self.triangles += idx.len() / 3 * if both { 2 } else { 1 };
        if self.triangles > MAX_TRIANGLES {
            return too_many();
        }
        let uv = match number(attributes, "TEXCOORD_0") {
            Some(i) => self.values::<2>(i)?.into_iter().map(|v| v.map(|x| if x.is_finite() { x as f32 } else { 0.0 })).collect(),
            None => Vec::new(),
        };
        let given = number(attributes, "NORMAL").map(|i| self.values::<3>(i)).transpose()?.unwrap_or_default();
        if (!uv.is_empty() && uv.len() != pos.len()) || (!given.is_empty() && given.len() != pos.len()) {
            return Err(damaged());
        }
        let mut part = Part { material, pos, nrm: Vec::new(), uv, idx };
        if given.is_empty() {
            flat(&mut part);
        } else {
            let side = if mirrors { -1.0 } else { 1.0 };
            let turned = |n: [f64; 3]| {
                let n = n.map(|x| x as f32);
                unit(std::array::from_fn(|r| (turn[0][r] * n[0] + turn[1][r] * n[1] + turn[2][r] * n[2]) * side)).unwrap_or([0.0, 1.0, 0.0])
            };
            part.nrm = given.into_iter().map(turned).collect();
        }
        if both {
            back(&mut part);
        }
        self.model.parts.push(part);
        Ok(())
    }

    /// Say what the file has and the scene does not show.
    fn notes(&mut self) {
        let doc = self.doc;
        let prims = || list(doc, "meshes").iter().flat_map(|m| list(m, "primitives"));
        let materials = list(doc, "materials");
        let has = |p: &Value, a: &str| p.pointer(&format!("/attributes/{a}")).is_some();
        let some = [
            (!list(doc, "animations").is_empty(), "It stands still: its animation is left out."),
            (
                !list(doc, "skins").is_empty() || prims().any(|p| !list(p, "targets").is_empty()),
                "It keeps the pose it was made in: bones and shape changes are left out.",
            ),
            (materials.iter().any(|m| m.get("alphaMode").is_some_and(|a| a != "OPAQUE")), "Its transparent parts are drawn solid."),
            (
                materials.iter().any(|m| ["normalTexture", "emissiveTexture", "occlusionTexture"].iter().any(|t| m.get(*t).is_some())),
                "Pictures for bumps, glow and shading are left out.",
            ),
            (
                materials.iter().any(|m| m.pointer("/pbrMetallicRoughness/metallicRoughnessTexture").is_some()),
                "Metal and roughness are the average of their pictures.",
            ),
            (prims().any(|p| has(p, "COLOR_0")), "Colours painted on its points are left out."),
            (list(doc, "extensionsUsed").iter().any(|e| e == "KHR_texture_transform"), "Pictures that are shifted or scaled on it are drawn as they are."),
            (!list(doc, "cameras").is_empty(), "Its own cameras are left out: the scene has one."),
        ];
        self.model.notes = some.into_iter().filter(|s| s.0).map(|s| s.1).collect();
    }
}

fn too_many<T>() -> Read<T> {
    no(format!("It has more than {MAX_TRIANGLES} triangles, too many to draw. Export a simpler version of it"))
}

/// Without normals a model has flat sides, says the standard: every triangle gets points of its own.
fn flat(p: &mut Part) {
    let n = p.idx.len();
    let (mut pos, mut nrm, mut uv) = (Vec::with_capacity(n), Vec::with_capacity(n), Vec::new());
    for t in p.idx.as_chunks::<3>().0 {
        let [a, b, c] = t.map(|i| p.pos[i as usize]);
        let (u, v): ([f32; 3], [f32; 3]) = (std::array::from_fn(|k| b[k] - a[k]), std::array::from_fn(|k| c[k] - a[k]));
        let n = unit([u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]]).unwrap_or([0.0, 1.0, 0.0]);
        pos.extend([a, b, c]);
        nrm.extend([n; 3]);
        if !p.uv.is_empty() {
            uv.extend(t.map(|i| p.uv[i as usize]));
        }
    }
    p.idx = (0..pos.len() as u32).collect();
    (p.pos, p.nrm, p.uv) = (pos, nrm, uv);
}

/// The same triangles once more, seen from behind.
fn back(p: &mut Part) {
    let n = p.pos.len() as u32;
    p.pos.extend_from_within(..);
    p.uv.extend_from_within(..);
    let behind: Vec<[f32; 3]> = p.nrm.iter().map(|n| n.map(|x| -x)).collect();
    p.nrm.extend(behind);
    let turned: Vec<u32> = p.idx.as_chunks::<3>().0.iter().flat_map(|t| [t[0] + n, t[2] + n, t[1] + n]).collect();
    p.idx.extend(turned);
}

#[cfg(test)]
#[path = "gltf_tests.rs"]
pub(super) mod tests;
