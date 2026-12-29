//! Video plug-ins in the panels, with the OpenFX test plug-in (`tests/plug-ins/build.sh`) when
//! `OFX_PLUGIN_PATH` says where it is: found in its own folder of the Effects panel, added to a clip,
//! changed and undone, and named when it fails or is missing.
//!
//! Set `FILMCRAFT_UI_SNAPSHOT_DIR=<dir>` to also write PNGs (`openfx-*.png`).

use std::path::PathBuf;
use std::sync::{Arc, MutexGuard, PoisonError};

use crate::audio_units_ui::ONE;
use crate::support::{Drive, Launch, builder, demo_session, driver, save_snapshot, with_snapshots};
use filmcraft_platform::{openfx::OpenFx, plugin_process};
use filmcraft_project::EffectInstance;
use filmcraft_render::video_plugins;
use serde_json::json;

const BENCH: &str = "ofx:in%2Esutrify%2Etest%2EBench:1";
const FOLDER: &str = "effects.folder.Video Effects/Sutra Motion / Tests";

driver!(Driver);

/// The plug-ins of the tests for one test at a time, and none afterwards.
struct Plugins(#[allow(dead_code)] MutexGuard<'static, ()>);

impl Plugins {
    /// `None`, said aloud, where they were not built.
    fn installed() -> Option<Self> {
        let dir = std::env::var_os("OFX_PLUGIN_PATH").map(PathBuf::from).filter(|d| d.join("Bench.ofx.bundle").is_dir());
        let Some(dir) = dir else {
            println!("SKIPPED: build the plug-ins with tests/plug-ins/build.sh and set OFX_PLUGIN_PATH");
            return None;
        };
        let g = ONE.lock().unwrap_or_else(PoisonError::into_inner);
        // the process that runs the plug-ins is a copy of this test program, as in audio_units_ui
        let run = "SUTRA_TEST_PLUGIN_HOST=1 exec \"$0\" audio_units_ui::be_the_helper_process --exact --nocapture --test-threads=1";
        plugin_process::set_program("/bin/sh".into(), vec!["-c".into(), run.into(), std::env::current_exe().unwrap().into()]);
        video_plugins::set_host(Some(Arc::new(OpenFx::new(vec![dir], None))));
        video_plugins::rescan();
        Some(Self(g))
    }
}

impl Drop for Plugins {
    fn drop(&mut self) {
        video_plugins::set_host(None);
    }
}

impl Driver {
    /// The demo with its first video clip selected and the Effects and Effect Controls panels open.
    fn demo() -> (Self, u64) {
        // a step short enough for two clicks to be a double-click
        let mut d = Self::open(demo_session(), with_snapshots(builder()).with_step_dt(1.0 / 60.0));
        d.harness.set_size(egui::vec2(1600.0, 1200.0));
        d.ok("ui.set", json!({"workspace": "Effects"}));
        let seq = d.exec("sequence.inspect", json!({}));
        let clip = &seq["video"][0]["items"][0];
        let id = clip["clip"].as_u64().unwrap();
        d.exec("playhead.set", json!({"time": clip["start"]}));
        d.exec("sequence.linkedSelection", json!({"on": false}));
        d.exec("timeline.select", json!({"clips": [id]}));
        d.frames(3);
        d.ok("ui.panel.show", json!({"panel": "Effects"}));
        (d, id)
    }
    fn plugin(&self) -> Option<(usize, EffectInstance)> {
        let q = self.harness.state().session.active_sequence().unwrap();
        q.video_tracks[0].items[0].effects.iter().cloned().enumerate().find(|(_, e)| e.effect == BENCH)
    }
    fn snapshot(&mut self, name: &str) {
        save_snapshot(self, 2, &format!("openfx-{name}.png"));
    }
}

#[test]
fn a_video_plug_in_is_added_from_its_own_folder_changed_and_undone() {
    let Some(_p) = Plugins::installed() else { return };
    let (mut d, clip) = Driver::demo();
    // it is listed in the folder it names, and found by its name and by that folder's
    for query in ["test bench", "sutra motion"] {
        d.ok("ui.set", json!({"effectsSearch": query}));
        d.frames(3);
        assert_eq!(d.ids("effects.item."), [format!("effects.item.{BENCH}")], "{query}");
        assert!(d.has(FOLDER), "{query}: {:?}", d.ids("effects.folder."));
    }
    let r = d.element(&format!("effects.item.{BENCH}")).unwrap();
    d.ok("ui.click", json!({"x": r[0] + 60.0, "y": r[1] + r[3] / 2.0, "count": 2}));
    d.frames(4);
    let (index, before) = d.plugin().expect("it is on the clip");
    assert_eq!(before.plugin.as_ref().unwrap().name, "Test Bench");
    assert!(d.has(&format!("effectControls.{BENCH}.gain.stopwatch")), "{:?}", d.ids("effectControls."));
    d.click(&format!("effectControls.{BENCH}.gain.stopwatch"));
    assert_eq!(d.plugin().unwrap().1.params["gain"].keyframes.len(), 1, "the gain is animated");
    d.exec("edit.undo", json!({}));
    d.exec("effects.setParam", json!({"clip": clip, "effect": index, "param": "gain", "value": 0.25}));
    d.snapshot("effect-controls");
    d.exec("edit.undo", json!({}));
    assert_eq!(d.plugin().unwrap().1, before);
}

#[test]
fn a_video_plug_in_that_is_not_installed_is_named_and_keeps_its_settings() {
    let Some(_p) = Plugins::installed() else { return };
    let (mut d, clip) = Driver::demo();
    d.exec("effects.apply", json!({"clips": [clip], "effect": BENCH}));
    let (index, _) = d.plugin().unwrap();
    d.exec("effects.setParam", json!({"clip": clip, "effect": index, "param": "gain", "value": 0.25}));
    let saved = d.plugin().unwrap().1;
    video_plugins::set_host(Some(Arc::new(OpenFx::new(Vec::new(), None))));
    video_plugins::rescan();
    d.frames(4);
    let key = format!("effectControls.effect.{BENCH}");
    assert!(d.has(&format!("{key}.problem")) && d.has(&format!("{key}.retry")), "{:?}", d.ids(&key));
    d.snapshot("missing");
    let status = d.exec("videoPlugins.status", json!({}));
    assert_eq!(status["missing"][0]["name"], "Test Bench");
    assert_eq!(d.plugin().unwrap().1, saved);
}
