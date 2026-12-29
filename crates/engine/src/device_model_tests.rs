//! The user's own 3D models through the commands: set, described, undone, refused in words.

use filmcraft_project::ParamValue;
use filmcraft_project::effect::device::{DEVICE_SCENE, MODEL_FILE, MODEL_SCREEN, OWN_MODEL};
use serde_json::json;

use crate::Session;

/// A `.gltf` with its points inside: a triangle called Body, and another called Screen.
fn model() -> String {
    let doc = json!({
        "asset": {"version": "2.0"},
        "scenes": [{"nodes": [0]}],
        "nodes": [{"mesh": 0}],
        "meshes": [{"primitives": [{"attributes": {"POSITION": 0}, "material": 0}, {"attributes": {"POSITION": 0}, "material": 1}]}],
        "materials": [{"name": "Body"}, {"name": "Screen"}],
        "accessors": [{"bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3"}],
        "bufferViews": [{"buffer": 0, "byteLength": 36}],
        // (0, 0, 0), (1, 0, 0), (0, 1, 0)
        "buffers": [{"byteLength": 36, "uri": "data:application/octet-stream;base64,AAAAAAAAAAAAAAAAAACAPwAAAAAAAAAAAAAAAAAAgD8AAAAA"}]
    });
    doc.to_string()
}

#[test]
fn a_model_is_set_described_and_undone_and_a_bad_one_is_refused_in_words() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("stand.gltf");
    std::fs::write(&file, model()).unwrap();
    std::fs::write(dir.path().join("broken.glb"), b"glTF\x02\0\0\0 and then nothing").unwrap();
    let mut s = Session::default();
    s.execute("file.openDemoProject", json!({})).unwrap();
    let clip = s.active_sequence().unwrap().video_tracks[0].items[0].id;
    let before = s.project.to_json();

    let d = s.execute("device.describeModel", json!({"file": file})).unwrap();
    assert_eq!((d["triangles"].as_u64(), d["materials"][1]["name"].as_str(), d["suggestedScreen"].as_u64()), (Some(2), Some("Screen"), Some(2)));
    for (cmd, args, word) in [
        ("device.setModel", json!({"clips": [clip.0], "file": dir.path().join("gone.glb")}), "missing"),
        ("device.setModel", json!({"clips": [clip.0], "file": dir.path().join("broken.glb")}), "broken.glb"),
        ("device.setModel", json!({"clips": [clip.0], "file": file, "screen": "Lid"}), "Body"),
        ("device.apply", json!({"clips": [clip.0], "device": "Your Own Model"}), "device.setModel"),
    ] {
        let why = s.execute(cmd, args).unwrap_err().to_string();
        assert!(why.contains(word), "{why}");
        assert_eq!(s.project.to_json(), before, "{cmd} changed something");
    }

    let scene = |s: &Session| s.active_sequence().unwrap().find_item(clip).unwrap().1.effect(DEVICE_SCENE).cloned();
    s.execute("device.setModel", json!({"clips": [clip.0], "file": file})).unwrap();
    let e = scene(&s).unwrap();
    assert_eq!(e.params["device"].value, ParamValue::Choice(OWN_MODEL));
    assert_eq!(e.params[MODEL_SCREEN].value, ParamValue::Float(2.0), "the material called Screen shows the clip");
    assert!(matches!(&e.params[MODEL_FILE].value, ParamValue::Text(f) if f.ends_with("stand.gltf")));
    // a device and back again: the model is remembered, and a reset keeps it
    s.execute("device.setDevice", json!({"clips": [clip.0], "device": "Phone"})).unwrap();
    s.execute("device.setDevice", json!({"clips": [clip.0], "device": "Your Own Model"})).unwrap();
    s.execute("device.resetScene", json!({"clips": [clip.0]})).unwrap();
    assert_eq!(scene(&s).unwrap().params[MODEL_FILE], e.params[MODEL_FILE]);
    s.execute("device.setModel", json!({"clips": [clip.0], "file": file, "screen": null})).unwrap();
    assert_eq!(scene(&s).unwrap().params[MODEL_SCREEN].value, ParamValue::Float(0.0));
    (0..5).for_each(|_| drop(s.execute("edit.undo", json!({})).unwrap()));
    assert_eq!(s.project.to_json(), before);
}

#[test]
fn pictures_are_made_anew_when_the_model_is_saved_again_or_goes_away() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("stand.gltf");
    std::fs::write(&file, model()).unwrap();
    let mut s = Session::default();
    s.execute("file.openDemoProject", json!({})).unwrap();
    let clip = s.active_sequence().unwrap().video_tracks[0].items[0].id;
    s.execute("device.setModel", json!({"clips": [clip.0], "file": file})).unwrap();
    s.saved_revision = s.revision;
    let q = s.state.active_sequence.unwrap();
    let look = |s: &mut Session| {
        s.model_files.looked = None;
        crate::device_scene::poll(s);
        let said = s.drain_events().iter().filter(|e| matches!(e, crate::Event::Toast { message, error: true } if message.contains("stand.gltf"))).count();
        let first = filmcraft_render::preview::video_segments(&s.project, q).first().map(|p| p.hash.clone());
        (s.render_revision(), first, said)
    };
    let first = look(&mut s);
    assert_eq!((look(&mut s), first.2), (first.clone(), 0), "nothing changed");
    std::fs::write(&file, model() + "\n").unwrap();
    let saved = look(&mut s);
    assert!(saved.0 > first.0 && saved.1 != first.1 && saved.2 == 0, "{first:?} {saved:?}");
    std::fs::remove_file(&file).unwrap();
    let gone = look(&mut s);
    assert!(gone.0 > saved.0 && gone.1 != saved.1 && gone.2 == 1, "{saved:?} {gone:?}");
    assert_eq!(look(&mut s), (gone.0, gone.1, 0), "said once");
    assert!(!s.is_dirty(), "none of it is an edit");
}
