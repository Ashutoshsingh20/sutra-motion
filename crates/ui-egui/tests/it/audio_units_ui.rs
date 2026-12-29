//! Audio plug-ins in the panels, with the Audio Units every Mac has: found in the Effects panel,
//! added to a clip and to a mixer slot, changed, animated, given a preset, and named when missing.
//!
//! Set `FILMCRAFT_UI_SNAPSHOT_DIR=<dir>` to also write PNGs (`audio-units-*.png`).

use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::support::{Drive, Launch, builder, demo_session, driver, pointer_drag_by, save_snapshot, with_snapshots};
use filmcraft_project::{EffectInstance, ParamValue};
use serde_json::json;

const LOWPASS: &str = "au:aufx:lpas:appl";
const REVERB: &str = "au:aufx:mrev:appl";

driver!(Driver);

/// The plug-ins of this Mac for one test at a time, and none afterwards: the other tests of this
/// program run without.
struct Plugins(#[allow(dead_code)] MutexGuard<'static, ()>);

/// The plug-in systems belong to the whole program: one test at a time, here and in `openfx_ui`.
pub static ONE: Mutex<()> = Mutex::new(());

impl Plugins {
    fn installed() -> Self {
        let g = ONE.lock().unwrap_or_else(PoisonError::into_inner);
        filmcraft_platform::audio_units::register();
        Self(g)
    }
}

/// The VST3 test plug-in (`tests/plug-ins/build.sh`), when `SUTRA_VST3_PATH` says where it is.
const BENCH: &str = "vst3:53757472614D6F74696F6E5462656E63";
const HELPER: &str = "SUTRA_TEST_PLUGIN_HOST";

impl Plugins {
    /// With the VST3 plug-ins of the tests. `None`, said aloud, where they were not built.
    fn with_vst3() -> Option<Self> {
        let dir = std::env::var_os("SUTRA_VST3_PATH").map(std::path::PathBuf::from).filter(|d| d.join("Test Bench.vst3").is_dir());
        let Some(dir) = dir else {
            println!("SKIPPED: build the plug-ins with tests/plug-ins/build.sh and set SUTRA_VST3_PATH");
            return None;
        };
        let run = format!("{HELPER}=1 exec \"$0\" audio_units_ui::be_the_helper_process --exact --nocapture --test-threads=1");
        filmcraft_platform::plugin_process::set_program("/bin/sh".into(), vec!["-c".into(), run.into(), std::env::current_exe().unwrap().into()]);
        let p = Self::installed();
        let vst3 = filmcraft_platform::vst3::Vst3::new(vec![dir], None, Vec::new());
        let all = filmcraft_platform::audio_plugins::AudioPlugins::with_vst3(vst3);
        filmcraft_render::audio_fx::plugins::set_host(Some(std::sync::Arc::new(all)));
        filmcraft_render::audio_fx::plugins::settle(std::time::Duration::from_secs(30));
        Some(p)
    }
}

/// Not a test: the process that runs the VST3 plug-ins of this test program is a copy of it.
#[test]
fn be_the_helper_process() {
    if std::env::var_os(HELPER).is_some() {
        filmcraft_platform::plugin_process::serve();
    }
}

/// From the panel onto a clip and into a mixer slot, changed, undone, and shown when it crashed.
#[test]
fn a_vst3_plug_in_is_used_like_any_other_effect() {
    let Some(_p) = Plugins::with_vst3() else { return };
    let (mut d, clip) = Driver::demo();
    d.ok("ui.panel.show", json!({"panel": "Effects"}));
    if !d.has("effects.folder.Audio Effects/VST3") {
        d.click("effects.folder.Audio Effects");
    }
    d.click("effects.folder.Audio Effects/VST3");
    assert!(d.has("effects.folder.Audio Effects/Audio Units"), "{:?}", d.ids("effects.folder."));
    d.ok("ui.set", json!({"effectsSearch": "test bench"}));
    d.frames(3);
    assert_eq!(d.ids("effects.item."), [format!("effects.item.{BENCH}")]);
    let r = d.element(&format!("effects.item.{BENCH}")).unwrap();
    d.ok("ui.set", json!({"effectsSearch": "test bench"}));
    d.frames(3);
    d.ok("ui.click", json!({"x": r[0] + 60.0, "y": r[1] + r[3] / 2.0, "count": 2}));
    d.frames(4);
    assert!(d.effects().iter().any(|e| e.effect == BENCH), "it is not on the clip; the program says: {:?}", d.harness.state().ui.status);
    assert_eq!(d.plugin(BENCH).plugin.as_ref().unwrap().maker, "Sutra Motion Tests");
    let gain = |d: &Driver| d.plugin(BENCH).params["p7"].value.as_f64().unwrap();
    d.click(&format!("effectControls.{BENCH}.p7.stopwatch"));
    assert_eq!(d.plugin(BENCH).params["p7"].keyframes.len(), 1, "the gain is animated");
    d.exec("edit.undo", json!({}));
    let index = d.effects().iter().position(|e| e.effect == BENCH).unwrap();
    d.exec("effects.setParam", json!({"clip": clip, "effect": index, "param": "p7", "value": -12.0}));
    assert_eq!(gain(&d), -12.0);
    d.snapshot("vst3-effect-controls");
    d.exec("edit.undo", json!({}));
    assert_eq!(gain(&d), 0.0);
    // the same plug-in in a mixer slot
    d.ok("ui.set", json!({"workspace": "Audio"}));
    d.frames(3);
    d.click("mixer.showEffects");
    d.click("mixer.A1.fx.0");
    d.click("mixer.A1.fx.0.folder.VST3");
    d.snapshot("vst3-slot-menu");
    d.click(&format!("mixer.A1.fx.0.{BENCH}"));
    assert_eq!(d.harness.state().session.active_sequence().unwrap().audio_tracks[0].effects[0].effect, BENCH);
}

impl Drop for Plugins {
    fn drop(&mut self) {
        filmcraft_render::audio_fx::plugins::set_host(None);
    }
}

impl Driver {
    /// The demo with its first audio clip selected and the Effects and Effect Controls panels open.
    fn demo() -> (Self, u64) {
        // a step short enough for two clicks to be a double-click
        let mut d = Self::open(demo_session(), with_snapshots(builder()).with_step_dt(1.0 / 60.0));
        d.harness.set_size(egui::vec2(1600.0, 1200.0));
        d.ok("ui.set", json!({"workspace": "Effects"}));
        let seq = d.exec("sequence.inspect", json!({}));
        let clip = &seq["audio"][0]["items"][0];
        let id = clip["clip"].as_u64().unwrap();
        d.exec("playhead.set", json!({"time": clip["start"]}));
        d.exec("sequence.linkedSelection", json!({"on": false}));
        d.exec("timeline.select", json!({"clips": [id]}));
        d.frames(3);
        for fx in ["volume", "channel_volume", "panner"] {
            d.click(&format!("effectControls.effect.{fx}.twirl"));
        }
        (d, id)
    }
    fn effects(&self) -> Vec<EffectInstance> {
        self.harness.state().session.active_sequence().unwrap().audio_tracks[0].items[0].effects.clone()
    }
    fn plugin(&self, id: &str) -> EffectInstance {
        self.effects().into_iter().find(|e| e.effect == id).unwrap_or_else(|| panic!("no {id} on the clip"))
    }
    fn drag(&mut self, id: &str, dx: f32) {
        let r = self.element(id).unwrap_or_else(|| panic!("no element {id}"));
        pointer_drag_by(self, egui::pos2(r[0] + r[2] / 2.0, r[1] + r[3] / 2.0), dx, 0.0, 6, 3);
    }
    /// The control `id` is inside the row below the effect's own, not cut off by it.
    fn assert_in_row(&mut self, effect: &str, id: &str) {
        let head = self.element(effect).unwrap_or_else(|| panic!("no {effect}"));
        let r = self.element(id).unwrap_or_else(|| panic!("no {id}"));
        let (top, bottom) = (head[1] + head[3] - 1.0, head[1] + 2.0 * head[3] + 1.0);
        assert!(r[1] >= top && r[1] + r[3] <= bottom, "{id} at {r:?} is not between {top} and {bottom}");
    }
    fn snapshot(&mut self, name: &str) {
        save_snapshot(self, 2, &format!("audio-units-{name}.png"));
    }
}

#[test]
fn a_plug_in_is_picked_in_the_effects_panel_and_changed_in_effect_controls() {
    let _p = Plugins::installed();
    let (mut d, _) = Driver::demo();
    d.ok("ui.panel.show", json!({"panel": "Effects"}));
    // through the folders
    if !d.has("effects.folder.Audio Effects/Audio Units") {
        d.click("effects.folder.Audio Effects");
    }
    d.click("effects.folder.Audio Effects/Audio Units");
    assert!(d.ids("effects.item.au:").len() > 5, "{:?}", d.ids("effects."));
    // and by searching for the maker or the name
    d.ok("ui.set", json!({"effectsSearch": "aulowpass"}));
    d.frames(3);
    assert_eq!(d.ids("effects.item."), [format!("effects.item.{LOWPASS}")]);
    d.snapshot("effects-panel");
    let item = json!({"id": format!("effects.item.{LOWPASS}")});
    let to = d.element("effectControls.dropTarget").unwrap();
    d.ok("ui.drag", json!({"from": item, "to": {"x": to[0] + to[2] / 2.0, "y": to[1] + to[3] / 2.0}, "steps": 8}));
    d.frames(4);
    let e = d.plugin(LOWPASS);
    assert_eq!(e.plugin.as_ref().unwrap().name, "AULowpass");
    // its parameters are rows with a stopwatch and a value
    let row = format!("effectControls.{LOWPASS}.p0");
    d.click(&format!("{row}.stopwatch"));
    assert_eq!(d.plugin(LOWPASS).params["p0"].keyframes.len(), 1, "the cutoff is animated");
    d.snapshot("effect-controls");
    d.click(&format!("effectControls.effect.{LOWPASS}.gate"));
    assert!(!d.plugin(LOWPASS).enabled);
}

#[test]
fn a_preset_of_the_plug_in_is_one_step_that_can_be_undone() {
    let _p = Plugins::installed();
    let (mut d, clip) = Driver::demo();
    d.exec("effects.apply", json!({"clips": [clip], "effect": "AUMatrixReverb"}));
    d.frames(3);
    let before = d.plugin(REVERB);
    let key = format!("effectControls.effect.{REVERB}");
    d.click(&format!("{key}.presets"));
    d.snapshot("presets");
    let items = d.ids(&format!("{key}.preset."));
    d.assert_in_row(&key, &format!("{key}.presets"));
    assert!(items.len() > 5, "{items:?}");
    d.click(&items[5]);
    let after = d.plugin(REVERB);
    assert!(after.params != before.params && after.plugin != before.plugin, "the preset changed the parameters and the settings");
    d.exec("edit.undo", json!({}));
    assert_eq!(d.plugin(REVERB), before);
}

#[test]
fn a_mixer_slot_takes_a_plug_in_and_opens_its_parameters() {
    let _p = Plugins::installed();
    let (mut d, _) = Driver::demo();
    d.ok("ui.set", json!({"workspace": "Audio"}));
    d.frames(3);
    d.click("mixer.showEffects");
    d.click("mixer.A1.fx.0");
    d.click("mixer.A1.fx.0.folder.Audio Units");
    d.snapshot("slot-menu");
    d.click(&format!("mixer.A1.fx.0.{LOWPASS}"));
    let cutoff = |d: &Driver| {
        let q = d.harness.state().session.active_sequence().unwrap().clone();
        let ParamValue::Float(v) = q.audio_tracks[0].effects[0].params["p0"].value else { panic!("a number") };
        v
    };
    let before = cutoff(&d);
    d.click("mixer.A1.fx.0");
    d.click("mixer.A1.fx.0.edit");
    d.frames(3);
    d.snapshot("slot-editor");
    d.drag(&format!("fxEditor.{LOWPASS}.param.p0"), -60.0);
    assert!(cutoff(&d) < before, "{before} -> {}", cutoff(&d));
}

/// What the speakers get (the program mix, in the blocks playback asks for) against what an export writes.
#[test]
fn playback_is_the_sound_of_the_export() {
    let _p = Plugins::installed();
    let (mut d, clip) = Driver::demo();
    d.exec("effects.apply", json!({"clips": [clip], "effect": REVERB}));
    d.exec("effects.apply", json!({"clips": [clip], "effect": LOWPASS}));
    let at = d.effects().len() - 1;
    for (time, cutoff) in [(0i64, 12_000.0), (254_016_000_000, 400.0)] {
        d.exec("effects.setParam", json!({"clip": clip, "effect": at, "param": "p0", "value": cutoff, "time": time, "keyframe": true}));
    }
    d.exec("mixer.addInsert", json!({"strip": "A1", "effect": "AUDynamicsProcessor"}));
    let s = &d.harness.state().session;
    let (seq, frames) = (s.state.active_sequence.unwrap(), 96_000usize);
    let mut play = filmcraft_ui_egui::playback_mix(s, seq, 48_000);
    let mut played = vec![0f32; frames * 2];
    for (n, block) in played.chunks_mut(1_024 * 2).enumerate() {
        play((n * 1_024) as i64, block, 2);
    }
    let provider = s.media.provider(s.project.clone(), s.services.clone());
    let mut exported: Vec<f32> = Vec::new();
    while exported.len() < frames * 2 {
        let from = exported.len() / 2;
        let b = filmcraft_render::audio::mix_sequence(&s.project, s.project.sequence(seq).unwrap(), from as i64, 1_601.min(frames - from), &provider);
        exported.extend(b.channels[0].iter().zip(&b.channels[1]).flat_map(|(l, r)| [*l, *r]));
    }
    assert!(exported.iter().any(|x| x.abs() > 0.01));
    let worst = played.iter().zip(&exported).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
    assert!(worst < 1e-6, "playback and export differ by {worst}");
    assert!(filmcraft_render::audio_fx::plugins::problems().is_empty());
}

#[test]
fn a_plug_in_that_is_not_installed_is_named_where_it_is_used() {
    let _p = Plugins::installed();
    let (mut d, clip) = Driver::demo();
    d.exec("effects.apply", json!({"clips": [clip], "effect": LOWPASS}));
    let saved = d.plugin(LOWPASS);
    // the same project on a Mac without the plug-in
    let gone = "au:aufx:zzzz:zzzz";
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("elsewhere.fcproj").to_string_lossy().into_owned();
    d.exec("file.saveAs", json!({"path": path}));
    let file = std::fs::read_to_string(&path).unwrap();
    assert!(file.contains(LOWPASS));
    std::fs::write(&path, file.replace(LOWPASS, gone).replace("AULowpass", "Studio Filter")).unwrap();
    d.exec("file.open", json!({"path": path, "force": true}));
    d.exec("sequence.linkedSelection", json!({"on": false}));
    d.exec("timeline.select", json!({"clips": [clip]}));
    d.frames(6);
    let kept = d.plugin(gone);
    assert_eq!((&kept.params, &kept.plugin.as_ref().unwrap().state), (&saved.params, &saved.plugin.as_ref().unwrap().state));
    let key = format!("effectControls.effect.{gone}");
    assert!(d.has(&key), "{:?}", d.ids("effectControls.effect."));
    d.assert_in_row(&key, &format!("{key}.retry"));
    d.snapshot("missing");
    let log = d.exec("events.list", json!({})).to_string();
    assert!(log.contains("Studio Filter (Apple)") && log.contains("not installed"), "{log}");
}
