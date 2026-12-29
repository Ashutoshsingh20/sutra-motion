//! The user's own 3D model in the 3D scene panel: picked from a file, shown with its materials, and
//! named when the file is gone.
//!
//! Set `FILMCRAFT_UI_SNAPSHOT_DIR=<dir>` to also write PNGs (`own-model-*.png`).

use std::sync::Arc;
use std::sync::mpsc::channel;

use crate::support::{Drive, builder, demo_session, driver, save_snapshot, start, with_snapshots};
use craft::host::{Picked, ScriptedFiles};
use craft::window::system::NoWindows;
use filmcraft_project::ParamValue;
use filmcraft_ui_egui::{
    FilmcraftApp,
    framework::{self, HostServices},
};
use serde_json::json;

driver! {
    Driver { files: Arc<ScriptedFiles> }
}

/// Two triangles, Body and in front of it Screen, with their points inside the file.
const MODEL: &str = r#"{"asset":{"version":"2.0"},"scenes":[{"nodes":[0,1]}],"nodes":[{"mesh":0},{"mesh":1,"translation":[0,0,0.1]}],
"meshes":[{"primitives":[{"attributes":{"POSITION":0},"material":0}]},{"primitives":[{"attributes":{"POSITION":0},"material":1}]}],
"materials":[{"name":"Body"},{"name":"Screen"}],"animations":[{}],
"accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3"}],"bufferViews":[{"buffer":0,"byteLength":36}],
"buffers":[{"byteLength":36,"uri":"data:application/octet-stream;base64,AAAAAAAAAAAAAAAAAACAPwAAAAAAAAAAAAAAAAAAgD8AAAAA"}]}"#;

impl Driver {
    fn new() -> Self {
        let (tx, rx) = channel();
        let files = Arc::new(ScriptedFiles::held());
        let host_files = files.clone();
        let app = FilmcraftApp::new(demo_session(), &egui::Context::default()).with_control(rx);
        let harness = with_snapshots(builder()).build_eframe(move |cc| {
            framework::install_headless_with(&cc.egui_ctx, Arc::new(NoWindows), HostServices { files: host_files, ..HostServices::headless() });
            app
        });
        start(Driver { harness, tx, files })
    }
    fn screen(&self) -> ParamValue {
        let q = self.harness.state().session.active_sequence().unwrap();
        q.video_tracks[0].items[0].effect("device_scene").unwrap().params["model_screen"].value.clone()
    }
}

#[test]
fn an_own_model_is_picked_from_a_file_and_its_screen_chosen() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("stand.gltf");
    std::fs::write(&file, MODEL).unwrap();
    let mut d = Driver::new();
    d.harness.set_size(egui::vec2(1600.0, 1200.0));
    let clip = d.exec("sequence.inspect", json!({}))["video"][0]["items"][0]["clip"].as_u64().unwrap();
    d.exec("timeline.select", json!({"clips": [clip]}));
    d.ok("ui.panel.show", json!({"panel": "3D Device Studio"}));
    d.frames(3);
    d.click("deviceStudio.chooseModel");
    d.frames(2);
    assert!(d.files.answer(Picked::Paths(vec![file.clone()])).is_some(), "the open panel was asked");
    d.frames(4);
    assert_eq!(d.screen(), ParamValue::Float(2.0), "the material called Screen");
    assert!(d.has("deviceStudio.param.model_screen") && !d.has("deviceStudio.param.bezel"), "{:?}", d.ids("deviceStudio.param."));
    save_snapshot(&mut d, 2, "own-model-studio.png");
    d.click("deviceStudio.param.model_screen");
    d.frames(2);
    let nowhere = d.ids("deviceStudio.param.model_screen").into_iter().find(|i| i.ends_with("option.0")).expect("Nowhere is a choice");
    d.click(&nowhere);
    assert_eq!(d.screen(), ParamValue::Float(0.0));
    // the file goes away: the panel says so, and nothing is lost
    let shown = d.harness.state().session.render_revision();
    std::fs::remove_file(&file).unwrap();
    // the files are looked at once a second
    std::thread::sleep(std::time::Duration::from_millis(1_100));
    d.frames(6);
    assert!(d.harness.state().session.render_revision() > shown, "the monitor makes its picture anew");
    assert!(!d.has("deviceStudio.param.model_screen"));
    save_snapshot(&mut d, 2, "own-model-missing.png");
    assert_eq!(d.screen(), ParamValue::Float(0.0));
}
