//! Models made here: right ones, and ones that try to do harm.

use super::*;
use serde_json::json;

fn floats(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}

/// A square of two triangles facing the viewer, its picture upright on it.
pub fn square() -> (Value, Vec<u8>) {
    let mut bin = floats(&[-1.0, -1.0, 0.0, 1.0, -1.0, 0.0, 1.0, 1.0, 0.0, -1.0, 1.0, 0.0]);
    bin.extend(floats(&[0.0, 0.0, 1.0].repeat(4)));
    bin.extend(floats(&[0.0, 1.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0]));
    bin.extend([0u16, 1, 2, 0, 2, 3].iter().flat_map(|i| i.to_le_bytes()));
    let doc = json!({
        "asset": {"version": "2.0"},
        "scenes": [{"nodes": [0]}],
        "nodes": [{"mesh": 0}],
        "meshes": [{"primitives": [{"attributes": {"POSITION": 0, "NORMAL": 1, "TEXCOORD_0": 2}, "indices": 3, "material": 0}]}],
        "materials": [{"name": "Glass", "pbrMetallicRoughness": {"baseColorFactor": [0.5, 0.25, 1.0, 1.0], "metallicFactor": 0.0, "roughnessFactor": 0.3}}],
        "accessors": [
            {"bufferView": 0, "componentType": 5126, "count": 4, "type": "VEC3"},
            {"bufferView": 0, "byteOffset": 48, "componentType": 5126, "count": 4, "type": "VEC3"},
            {"bufferView": 0, "byteOffset": 96, "componentType": 5126, "count": 4, "type": "VEC2"},
            {"bufferView": 0, "byteOffset": 128, "componentType": 5123, "count": 6, "type": "SCALAR"}
        ],
        "bufferViews": [{"buffer": 0, "byteLength": bin.len()}],
        "buffers": [{"byteLength": bin.len()}]
    });
    (doc, bin)
}

pub fn glb(doc: &Value, bin: &[u8]) -> Vec<u8> {
    let mut json = serde_json::to_vec(doc).unwrap();
    json.resize(json.len().next_multiple_of(4), b' ');
    let mut bin = bin.to_vec();
    bin.resize(bin.len().next_multiple_of(4), 0);
    let mut out = b"glTF".to_vec();
    out.extend(2u32.to_le_bytes());
    out.extend((12 + 16 + json.len() as u32 + bin.len() as u32).to_le_bytes());
    for (kind, data) in [(0x4E4F_534Au32, &json), (0x004E_4942, &bin)] {
        out.extend((data.len() as u32).to_le_bytes());
        out.extend(kind.to_le_bytes());
        out.extend(data);
    }
    out
}

fn none(name: &str, _: usize) -> Read<Vec<u8>> {
    no(format!("The file “{name}” is missing"))
}

fn taken(doc: &Value, bin: &[u8]) -> Model {
    read(&glb(doc, bin), &none).unwrap()
}

fn why(doc: &Value, bin: &[u8]) -> String {
    read(&glb(doc, bin), &none).expect_err("it was taken").0
}

fn near(a: [f32; 3], b: [f32; 3]) -> bool {
    a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-5)
}

/// Whether every triangle runs counter-clockwise seen along its normals.
fn faces_its_normals(p: &Part) -> bool {
    p.idx.as_chunks::<3>().0.iter().all(|t| {
        let [a, b, c] = t.map(|i| p.pos[i as usize]);
        let (u, v): ([f32; 3], [f32; 3]) = (std::array::from_fn(|k| b[k] - a[k]), std::array::from_fn(|k| c[k] - a[k]));
        let cross = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]];
        (0..3).map(|k| cross[k] * p.nrm[t[0] as usize][k]).sum::<f32>() > 0.0
    })
}

#[test]
fn a_square_has_its_points_normals_and_material() {
    let (doc, bin) = square();
    let m = taken(&doc, &bin);
    let p = &m.parts[0];
    assert_eq!((m.parts.len(), p.idx.as_slice(), m.triangles()), (1, &[0, 1, 2, 0, 2, 3][..], 2));
    assert_eq!((p.pos[2], p.nrm[2], p.uv[2]), ([1.0, 1.0, 0.0], [0.0, 0.0, 1.0], [1.0, 0.0]));
    let g = &m.materials[p.material];
    assert_eq!((g.name.as_str(), g.color, g.metal, g.rough), ("Glass", [0.5, 0.25, 1.0], 0.0, 0.3));
    assert!(m.notes.is_empty() && m.materials.len() == 1);
}

#[test]
fn nodes_place_turn_and_mirror_what_is_in_them() {
    let (mut doc, bin) = square();
    // a quarter turn about y inside a node that is twice as large and one unit up
    let h = std::f32::consts::FRAC_1_SQRT_2;
    doc["nodes"] = json!([{"children": [1], "scale": [2, 2, 2], "translation": [0, 1, 0]}, {"mesh": 0, "rotation": [0, h, 0, h]}]);
    let p = &taken(&doc, &bin).parts[0];
    assert!(near(p.pos[1], [0.0, -1.0, -2.0]) && near(p.nrm[1], [1.0, 0.0, 0.0]) && faces_its_normals(p), "{p:?}");
    // the same as a matrix, by columns
    doc["nodes"] = json!([{"mesh": 0, "matrix": [0, 0, -2, 0, 0, 2, 0, 0, 2, 0, 0, 0, 0, 1, 0, 1]}]);
    assert!(near(taken(&doc, &bin).parts[0].pos[1], p.pos[1]));
    // mirrored, in one direction and in all three: what faced the viewer has a front on that side
    for (scale, normal) in [(json!([-1, 1, 1]), [0.0, 0.0, 1.0]), (json!([-1, -1, -1]), [0.0, 0.0, -1.0])] {
        doc["nodes"] = json!([{"mesh": 0, "scale": scale}]);
        let p = &taken(&doc, &bin).parts[0];
        assert!(faces_its_normals(p) && near(p.nrm[0], normal), "{scale}: {:?}", p.nrm[0]);
    }
    // uneven sizes: the normal of a slope leans the other way
    let slope = unit([1.0, 1.0, 0.0]).unwrap();
    let (k, _) = normals(&[[1.0, 0.0, 0.0, 0.0], [0.0, 4.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]]);
    let n: [f32; 3] = std::array::from_fn(|r| k[0][r] * slope[0] + k[1][r] * slope[1] + k[2][r] * slope[2]);
    assert!(near(unit(n).unwrap(), unit([4.0, 1.0, 0.0]).unwrap()));
}

#[test]
fn without_normals_sides_are_flat_and_strips_and_fans_are_triangles() {
    let (mut doc, bin) = square();
    doc["meshes"][0]["primitives"][0]["attributes"].as_object_mut().unwrap().remove("NORMAL");
    let p = &taken(&doc, &bin).parts[0];
    assert_eq!((p.pos.len(), p.nrm.len(), p.uv.len()), (6, 6, 6));
    assert!(p.nrm.iter().all(|n| *n == [0.0, 0.0, 1.0]));
    for (mode, order) in [(5, vec![0u32, 1, 2, 2, 1, 3]), (6, vec![0, 1, 2, 0, 2, 3])] {
        let (mut doc, bin) = square();
        let p = &mut doc["meshes"][0]["primitives"][0];
        p["mode"] = json!(mode);
        p.as_object_mut().unwrap().remove("indices");
        assert_eq!(taken(&doc, &bin).parts[0].idx, order, "mode {mode}");
    }
}

#[test]
fn a_two_sided_material_is_seen_from_behind_too() {
    let (mut doc, bin) = square();
    doc["materials"][0]["doubleSided"] = json!(true);
    let m = taken(&doc, &bin);
    let p = &m.parts[0];
    assert_eq!((m.triangles(), p.uv.len()), (4, 8));
    assert!(faces_its_normals(p) && p.nrm.contains(&[0.0, 0.0, 1.0]) && p.nrm.iter().any(|n| n[2] == -1.0));
}

#[test]
fn whole_numbers_can_stand_for_points() {
    // KHR_mesh_quantization: a corner at 127 of 127
    let (mut doc, _) = square();
    let mut bin: Vec<u8> = [-127i8, -127, 0, 0, 127, -127, 0, 0, 127, 127, 0, 0].iter().map(|v| *v as u8).collect();
    bin.extend([0u8, 1, 2]);
    doc["extensionsRequired"] = json!(["KHR_mesh_quantization"]);
    doc["meshes"][0]["primitives"][0] = json!({"attributes": {"POSITION": 0}, "indices": 1});
    doc["accessors"] = json!([
        {"bufferView": 0, "componentType": 5120, "normalized": true, "count": 3, "type": "VEC3"},
        {"bufferView": 1, "componentType": 5121, "count": 3, "type": "SCALAR"}
    ]);
    doc["bufferViews"] = json!([{"buffer": 0, "byteLength": 12, "byteStride": 4}, {"buffer": 0, "byteOffset": 12, "byteLength": 3}]);
    doc["buffers"][0]["byteLength"] = json!(bin.len());
    let m = taken(&doc, &bin);
    assert_eq!((m.parts[0].pos[2], m.materials[m.parts[0].material].name.as_str()), ([1.0, 1.0, 0.0], "No Material"));
}

#[test]
fn a_gltf_takes_its_data_from_beside_it_or_from_inside_and_from_nowhere_else() {
    let (mut doc, bin) = square();
    doc["buffers"][0]["uri"] = json!("my%20model.bin");
    let root = std::env::temp_dir().join(format!("sutra-gltf-{}", std::process::id()));
    let dir = root.join("model");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("a.gltf");
    std::fs::write(&file, serde_json::to_vec(&doc).unwrap()).unwrap();
    assert!(load(&file).unwrap_err().0.contains("“my model.bin” is missing"));
    std::fs::write(dir.join("my model.bin"), &bin).unwrap();
    assert_eq!(load(&file).unwrap().parts.len(), 1);
    assert!(load(&dir.join("b.glb")).unwrap_err().0.contains("b.glb") && load(&dir).unwrap_err().0.contains("not a file"));
    // a link that leads out of the folder is outside as well
    #[cfg(unix)]
    {
        std::fs::write(root.join("secret.bin"), &bin).unwrap();
        std::os::unix::fs::symlink(root.join("secret.bin"), dir.join("link.bin")).unwrap();
        doc["buffers"][0]["uri"] = json!("link.bin");
        std::fs::write(&file, serde_json::to_vec(&doc).unwrap()).unwrap();
        assert!(load(&file).unwrap_err().0.contains("not in its own folder"));
    }
    std::fs::remove_dir_all(&root).unwrap();
    for bad in ["../secret.bin", "/etc/passwd", "%2e%2e/secret.bin", "https://example.com/a.bin", "file:///etc/passwd", "a/../../b", "a%00b"] {
        assert!(beside(Path::new("/models"), bad).is_err(), "{bad}");
    }
    assert_eq!(beside(Path::new("/models"), "parts/a.bin").unwrap(), Path::new("/models/parts/a.bin"));
    // the examples of RFC 4648
    for (text, plain) in [("", ""), ("Zg==", "f"), ("Zm8=", "fo"), ("Zm9v", "foo"), ("Zm9vYmFy", "foobar")] {
        assert_eq!(data_uri(&format!("data:application/octet-stream;base64,{text}")).unwrap().unwrap(), plain.as_bytes());
    }
    assert!(data_uri("data:text/plain,hello").unwrap().is_err() && data_uri("data:;base64,!!").unwrap().is_err() && data_uri("a.bin").is_none());
}

#[test]
fn what_is_not_supported_is_said_in_words() {
    let (mut doc, bin) = square();
    doc["extensionsRequired"] = json!(["KHR_draco_mesh_compression"]);
    assert!(why(&doc, &bin).contains("without compression"));
    doc["extensionsRequired"] = json!(["KHR_mesh_quantization", "ACME_magic"]);
    assert_eq!(why(&doc, &bin), "It needs ACME_magic, which is not supported");
    let (mut doc, bin) = square();
    doc["asset"]["version"] = json!("1.0");
    assert!(why(&doc, &bin).contains("1.0"));
    let (mut doc, bin) = square();
    doc["meshes"][0]["primitives"][0]["mode"] = json!(1);
    assert!(why(&doc, &bin).contains("nothing to see"));
    for not_one in [&b"hello"[..], b"", b"{}", b"[]", b"null", b"glTF", b"glTF\x01\0\0\0"] {
        assert!(!read(not_one, &none).unwrap_err().0.is_empty());
    }
    // what is there but not shown
    let (mut doc, bin) = square();
    doc["animations"] = json!([{}]);
    doc["skins"] = json!([{}]);
    doc["cameras"] = json!([{}]);
    doc["materials"][0]["alphaMode"] = json!("BLEND");
    let notes = taken(&doc, &bin).notes;
    assert_eq!(notes.len(), 4, "{notes:?}");
}

#[test]
fn a_file_that_lies_about_itself_is_refused_and_never_believed() {
    let (doc, bin) = square();
    let lie = |change: &dyn Fn(&mut Value)| {
        let mut d = doc.clone();
        change(&mut d);
        why(&d, &bin)
    };
    let huge = json!(u64::MAX);
    lie(&|d| d["accessors"][0]["count"] = json!(50));
    lie(&|d| d["accessors"][0]["count"] = huge.clone());
    lie(&|d| d["accessors"][0]["count"] = json!(-1));
    lie(&|d| d["accessors"][0]["byteOffset"] = huge.clone());
    lie(&|d| d["accessors"][3]["byteOffset"] = json!(139));
    lie(&|d| d["bufferViews"][0]["byteOffset"] = huge.clone());
    lie(&|d| d["bufferViews"][0]["byteStride"] = huge.clone());
    lie(&|d| d["bufferViews"][0]["buffer"] = json!(9));
    lie(&|d| d["buffers"][0]["byteLength"] = json!(1u64 << 40));
    lie(&|d| d["accessors"][1]["count"] = json!(3));
    lie(&|d| d["accessors"][0]["type"] = json!("VEC4"));
    lie(&|d| d["accessors"][0]["componentType"] = json!(7));
    lie(&|d| d["scenes"][0]["nodes"] = json!([7]));
    lie(&|d| d["nodes"][0]["mesh"] = json!(7));
    // a triangle with a corner that does not exist
    let mut b = bin.clone();
    b[128..130].copy_from_slice(&9u16.to_le_bytes());
    assert_eq!(why(&doc, &b), DAMAGED);
    // points that are nowhere, and ones that the size of a node throws there
    b = bin.clone();
    b[..4].copy_from_slice(&f32::NAN.to_le_bytes());
    assert!(why(&doc, &b).contains("nowhere"));
    assert!(lie(&|d| d["nodes"] = json!([{"children": [1], "scale": [1e30, 1e30, 1e30]}, {"mesh": 0, "scale": [1e30, 1e30, 1e30]}])).contains("nowhere"));
    // one part inside itself, two inside each other, and a tree that doubles with every step
    assert!(lie(&|d| d["nodes"] = json!([{"children": [0]}])).contains("without end"));
    assert!(lie(&|d| d["nodes"] = json!([{"children": [1]}, {"children": [0]}])).contains("without end"));
    let doubling: Value = (0..60).map(|i| json!({"children": [i + 1, i + 1]})).chain([json!({"mesh": 0})]).collect();
    lie(&|d| d["nodes"] = doubling.clone());
}

#[test]
fn small_files_cannot_ask_for_much_memory() {
    // a big part without a triangle, used again and again
    let n = 200_000usize;
    let mut bin = floats(&vec![0.5; n * 3]);
    bin.extend([0u8; 4]);
    let doc = json!({
        "asset": {"version": "2.0"},
        "scenes": [{"nodes": (0..50_000).map(|_| 0).collect::<Vec<_>>()}],
        "nodes": [{"mesh": 0}],
        "meshes": [{"primitives": [{"attributes": {"POSITION": 0}, "indices": 1}]}],
        "accessors": [
            {"bufferView": 0, "componentType": 5126, "count": n, "type": "VEC3"},
            {"bufferView": 0, "componentType": 5121, "count": 2, "type": "SCALAR"}
        ],
        "bufferViews": [{"buffer": 0, "byteLength": bin.len()}],
        "buffers": [{"byteLength": bin.len()}]
    });
    let started = std::time::Instant::now();
    assert!(why(&doc, &bin).contains("too many"));
    // the same large picture many times
    let (mut doc, mut bin) = square();
    bin.resize(20 << 20, 0);
    (doc["buffers"][0]["byteLength"], doc["bufferViews"][0]["byteLength"]) = (json!(bin.len()), json!(bin.len()));
    doc["images"] = (0..60).map(|_| json!({"bufferView": 0})).collect();
    assert!(why(&doc, &bin).contains("512 MB"));
    doc["images"] = (0..65).map(|_| json!({"bufferView": 0})).collect();
    assert!(why(&doc, &bin).contains("more than 64 pictures"));
    // a description of nothing but numbers
    let mut text = b"{\"a\":[".to_vec();
    text.extend(b"0,".repeat(MAX_VALUES + 1));
    text.extend(b"0]}");
    assert!(read(&text, &none).unwrap_err().0.contains("too large"));
    // and one that is nested deeper than the stack is
    assert!(read(&b"[".repeat(5_000_000), &none).is_err());
    assert!(started.elapsed().as_secs() < 20, "{:?}", started.elapsed());
    // a side file gets no more than what is left
    let (mut doc, _) = square();
    doc["buffers"] = json!([{"uri": "a.bin", "byteLength": 1}, {"uri": "b.bin", "byteLength": 1}]);
    let asked = std::cell::RefCell::new(Vec::new());
    let _ = read(&serde_json::to_vec(&doc).unwrap(), &|_, most| {
        asked.borrow_mut().push(most);
        Ok(vec![0; 1_000])
    });
    assert!(matches!(asked.borrow()[..], [a, b] if a < BUDGET && b == a - 1_000), "{asked:?}");
}

#[test]
fn no_cut_and_no_changed_byte_does_more_than_fail() {
    let (doc, bin) = square();
    let whole = glb(&doc, &bin);
    for n in 0..whole.len() {
        let _ = read(&whole[..n], &none);
        for flip in [0xff, 0x01, 0x20] {
            let mut b = whole.clone();
            b[n] ^= flip;
            let _ = read(&b, &none);
        }
    }
    // the binary part alone, where every value is a legal one: many seeds, always the same
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    for _ in 0..3_000 {
        let mut b = bin.clone();
        for _ in 0..4 {
            seed = seed.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(1);
            let at = (seed >> 33) as usize % b.len();
            b[at] = (seed >> 24) as u8;
        }
        if let Ok(m) = read(&glb(&doc, &b), &none) {
            assert!(m.parts.iter().all(|p| p.pos.iter().chain(&p.nrm).flatten().all(|x| x.is_finite())));
        }
    }
}
