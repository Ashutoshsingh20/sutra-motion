//! Plug-ins through engine commands, with a made-up plug-in system: a gain whose settings are text.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use filmcraft_project::{TrackItem, effect::plugin::AUDIO_UNITS};
use filmcraft_render::audio_fx::plugins::{ParamEvent, PluginConfig, PluginHost, PluginInstance, PluginParam, set_host};

use super::*;
use crate::Event;

const GAIN: &str = "au:aufx:gain:test";
const BROKEN: &str = "au:aufx:brkn:test";
const SHUT: &str = "au:aufx:shut:test";

/// Installed plug-ins by id and name.
struct Fake(Vec<(&'static str, &'static str)>);

/// Settings are `gain=<number>;mode=<0|1|2>`.
fn read(state: &[u8]) -> std::result::Result<(f64, f64), PluginError> {
    let refused = || PluginError::Unsupported("it does not accept these settings".into());
    let text = std::str::from_utf8(state).map_err(|_| refused())?;
    let (g, m) = text.split_once(';').ok_or_else(refused)?;
    let number = |s: &str, k: &str| s.strip_prefix(k).and_then(|s| s.parse().ok()).ok_or_else(refused);
    Ok((number(g, "gain=")?, number(m, "mode=")?))
}

impl PluginHost for Fake {
    fn list(&self) -> Vec<PluginInfo> {
        let info = |(id, name): &(&str, &str)| PluginInfo { id: (*id).into(), name: (*name).into(), maker: "Test Audio".into(), version: "1.2.0".into() };
        self.0.iter().map(info).collect()
    }
    fn rescan(&self) -> Vec<PluginInfo> {
        self.list()
    }
    fn describe(&self, id: &str, state: Option<&PluginState>) -> std::result::Result<PluginDescription, PluginError> {
        let info = self.list().into_iter().find(|i| i.id == id).ok_or(PluginError::Missing)?;
        if id == SHUT {
            return Err(PluginError::Failed("no licence".into()));
        }
        let (gain, mode) = state.map_or(Ok((1.0, 0.0)), |s| read(s.bytes()))?;
        let number = PluginParamKind::Number { min: 0.0, max: 4.0, unit: String::new(), decimals: 2 };
        let choice = PluginParamKind::Choice(["Soft", "Hard", "Wild"].map(String::from).to_vec());
        let param = |id: &str, label: &str, kind, value| PluginParam { id: id.into(), label: label.into(), group: None, kind, value, animatable: true };
        Ok(PluginDescription {
            info,
            params: vec![param("p0", "Gain", number, gain), param("p1", "Mode", choice, mode)],
            hidden_params: 0,
            state: format!("gain={gain};mode={mode}").into_bytes(),
            presets: vec!["Quiet".into(), "Loud".into()],
            latency_seconds: 0.0,
            tail_seconds: 0.0,
            separate_process: true,
        })
    }
    fn describe_preset(&self, id: &str, preset: usize) -> std::result::Result<PluginDescription, PluginError> {
        self.describe(id, PluginState::new(if preset == 0 { b"gain=0.25;mode=1" } else { b"gain=2;mode=2" }).as_ref())
    }
    fn save_state(&self, id: &str, state: &PluginState, params: &[(String, f32)]) -> std::result::Result<Vec<u8>, PluginError> {
        self.describe(id, Some(state))?;
        let v = |k: &str| params.iter().find(|p| p.0 == k).map_or(0.0, |p| p.1);
        Ok(format!("gain={};mode={}", v("p0"), v("p1")).into_bytes())
    }
    fn create(&self, c: &PluginConfig) -> std::result::Result<Box<dyn PluginInstance>, PluginError> {
        self.describe(c.id, Some(c.state).filter(|s| !s.is_empty()))?;
        let gain = c.params.iter().find(|p| p.0 == "p0").map_or(1.0, |p| p.1);
        Ok(Box::new(Gain { ids: vec!["p0".into(), "p1".into()], gain, broken: c.id == BROKEN }))
    }
}

struct Gain {
    ids: Vec<String>,
    gain: f32,
    broken: bool,
}

impl PluginInstance for Gain {
    fn params(&self) -> &[String] {
        &self.ids
    }
    fn latency(&self) -> usize {
        0
    }
    fn tail(&self) -> f64 {
        0.0
    }
    fn render(&mut self, input: &[Vec<f32>], events: &[ParamEvent], output: &mut [Vec<f32>], _: Duration) -> std::result::Result<(), PluginError> {
        for e in events.iter().filter(|e| e.param == 0) {
            self.gain = e.value;
        }
        for (x, y) in input.iter().zip(output) {
            y.iter_mut().zip(x).for_each(|(y, x)| *y = if self.broken { f32::NAN } else { x * self.gain });
        }
        Ok(())
    }
}

const ALL: [(&str, &str); 3] = [(GAIN, "Test Gain"), (BROKEN, "Broken One"), (SHUT, "Shut")];

/// One test at a time with these plug-ins installed: the plug-in system belongs to the whole program.
fn with<R>(plugins: &[(&'static str, &'static str)], f: impl FnOnce() -> R) -> R {
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    set_host(Some(Arc::new(Fake(plugins.to_vec()))));
    let r = f();
    set_host(None);
    r
}

fn install(plugins: &[(&'static str, &'static str)]) {
    set_host(Some(Arc::new(Fake(plugins.to_vec()))));
}

fn demo() -> Session {
    let mut s = Session::default();
    s.execute("file.openDemoProject", json!({})).unwrap();
    s
}

fn clip(s: &Session) -> &TrackItem {
    &s.active_sequence().unwrap().audio_tracks[0].items[0]
}

/// The first audio track on its own, inside its first clip.
fn sound(s: &Session) -> Vec<f32> {
    let provider = s.media.provider(s.project.clone(), s.services.clone());
    let from = clip(s).start.to_units_floor(48_000);
    let mut alone = s.active_sequence().unwrap().clone();
    alone.audio_tracks.truncate(1);
    filmcraft_render::audio::mix_sequence(&s.project, &alone, from + 4_800, 9_600, &provider).channels.swap_remove(0)
}

fn errors(s: &mut Session) -> Vec<String> {
    s.drain_events().into_iter().filter_map(|e| if let Event::Toast { message, error: true } = e { Some(message) } else { None }).collect()
}

/// Add plug-in `effect` to the first audio clip: its place.
fn add(s: &mut Session, effect: &str) -> Value {
    let c = clip(s).id.0;
    let v = s.execute("effects.apply", json!({"clips": [c], "effect": effect})).unwrap();
    json!({"clip": c, "index": v["applied"][0]["index"]})
}

fn and(mut a: Value, b: Value) -> Value {
    a.as_object_mut().unwrap().extend(b.as_object().unwrap().clone());
    a
}

#[test]
fn a_plug_in_is_found_added_and_changed_like_a_built_in_effect() {
    with(&ALL, || {
        let mut s = demo();
        let listed = s.execute("audioUnits.list", json!({"query": "gain"})).unwrap();
        assert_eq!((listed.as_array().unwrap().len(), &listed[0]["id"]), (1, &json!(GAIN)));
        let folder = s.execute("effects.list", json!({"folder": AUDIO_UNITS.join("/")})).unwrap();
        assert_eq!(folder.as_array().unwrap().len(), ALL.len());
        assert!(
            s.execute("effects.list", json!({"kind": "Video"})).unwrap().as_array().unwrap().iter().all(|e| e["path"] != json!("Audio Effects/Audio Units"))
        );
        // on a clip by its name, and undone
        let (project, plain) = (s.project.clone(), sound(&s));
        let at = add(&mut s, "test gain");
        s.execute("effects.setParam", json!({"clip": at["clip"], "effect": at["index"], "param": "p0", "value": 0.5})).unwrap();
        s.execute("effects.setParam", json!({"clip": at["clip"], "effect": at["index"], "param": "p1", "value": "Wild"})).unwrap();
        assert!(sound(&s).iter().zip(&plain).all(|(a, b)| (a - b * 0.5).abs() < 1e-6) && plain.iter().any(|x| x.abs() > 0.01));
        for _ in 0..3 {
            s.undo();
        }
        assert_eq!(s.project, project);
        // on a track by its id
        let id = s.active_sequence().unwrap().audio_tracks[0].id.0;
        s.execute("mixer.addInsert", json!({"strip": id, "effect": GAIN})).unwrap();
        s.execute("mixer.setInsert", json!({"strip": id, "slot": 0, "params": {"p0": 2.0}})).unwrap();
        assert_eq!(used(&s.project), [Used { id: GAIN.into(), name: "Test Gain".into(), maker: "Test Audio".into(), count: 1 }]);
    });
}

#[test]
fn a_plug_in_that_cannot_be_used_says_why() {
    with(&ALL, || {
        let mut s = demo();
        let c = clip(&s).id.0;
        let mut why = |cmd: &str, p: Value| s.execute(cmd, p).unwrap_err().to_string();
        assert!(why("effects.apply", json!({"clips": [c], "effect": "Shut"})).contains("Shut reported an error: no licence"));
        assert!(why("effects.apply", json!({"clips": [c], "effect": "au:aufx:gone:test"})).contains("not installed"));
        assert!(why("mixer.addInsert", json!({"strip": "A1", "effect": SHUT})).contains("no licence"));
        assert!(why("effects.apply", json!({"clips": [c], "effect": "nothing like it"})).contains("unknown effect"));
        assert!(why("audioUnits.describe", json!({"effect": "Shut"})).contains("no licence"));
    });
}

#[test]
fn settings_are_read_set_and_undone() {
    with(&ALL, || {
        let mut s = demo();
        let at = add(&mut s, GAIN);
        s.execute("effects.setParam", json!({"clip": at["clip"], "effect": at["index"], "param": "p0", "value": 3.0})).unwrap();
        let got = s.execute("audioUnits.getState", at.clone()).unwrap();
        assert_eq!(PluginState::from_base64(got["state"].as_str().unwrap()).unwrap().bytes(), b"gain=3;mode=0", "the parameters are in it");
        let value = |s: &Session, p: &str| clip(s).effects.iter().find(|e| e.effect == GAIN).unwrap().params[p].value.clone();
        s.execute("audioUnits.applyPreset", and(at.clone(), json!({"preset": "loud"}))).unwrap();
        assert_eq!((value(&s, "p0"), value(&s, "p1")), (ParamValue::Float(2.0), ParamValue::Choice(2)));
        s.undo();
        assert_eq!((value(&s, "p0"), value(&s, "p1")), (ParamValue::Float(3.0), ParamValue::Choice(0)));
        // Reset brings back the settings the plug-in starts with, not only the parameters
        let fresh = find_effect(GAIN).unwrap().instance();
        s.execute("audioUnits.applyPreset", and(at.clone(), json!({"preset": "Loud"}))).unwrap();
        s.execute("effects.reset", at.clone()).unwrap();
        assert_eq!(clip(&s).effects.iter().find(|e| e.effect == GAIN).unwrap(), &fresh);
        s.undo();
        // the settings read before, put on another instance
        s.execute("audioUnits.applyPreset", and(at.clone(), json!({"preset": 0}))).unwrap();
        s.execute("audioUnits.setState", and(at.clone(), json!({"state": got["state"]}))).unwrap();
        assert_eq!(value(&s, "p0"), ParamValue::Float(3.0));
        // refused, and nothing changed
        let before = s.project.clone();
        for bad in [json!("not base64!"), json!(""), json!(PluginState::new(b"other plug-in").unwrap().to_base64())] {
            assert!(s.execute("audioUnits.setState", and(at.clone(), json!({"state": bad}))).is_err());
        }
        assert!(s.execute("audioUnits.applyPreset", and(at.clone(), json!({"preset": 7}))).is_err());
        assert!(s.execute("audioUnits.getState", json!({"clip": at["clip"], "index": 0})).unwrap_err().to_string().contains("not an audio plug-in"));
        assert_eq!(s.project, before);
        // a parameter with keyframes keeps them, and the answer names it
        let key = json!({"clip": at["clip"], "effect": at["index"], "param": "p0", "value": 1.0, "keyframe": true, "time": clip(&s).start.0});
        s.execute("effects.setParam", key).unwrap();
        let r = s.execute("audioUnits.applyPreset", and(at, json!({"preset": "Loud"}))).unwrap();
        assert_eq!(r["animated"], json!(["Gain"]));
    });
}

#[test]
fn a_project_without_its_plug_in_opens_whole_says_so_once_and_warns_in_the_export() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("with plug-in.fcproj").to_string_lossy().into_owned();
    with(&ALL, || {
        let mut s = demo();
        let plain = sound(&s);
        let at = add(&mut s, GAIN);
        s.execute("effects.setParam", json!({"clip": at["clip"], "effect": at["index"], "param": "p0", "value": 0.5})).unwrap();
        s.execute("file.saveAs", json!({"path": file})).unwrap();
        let effect = clip(&s).effects.last().unwrap().clone();
        let half = sound(&s);

        install(&[]);
        let mut s = Session::default();
        s.execute("file.open", json!({"path": file})).unwrap();
        assert_eq!(clip(&s).effects.last().unwrap(), &effect);
        assert_eq!(sound(&s), plain, "the sound passes unchanged");
        s.poll_persistence();
        s.poll_persistence();
        let told = errors(&mut s);
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(told[0].contains("Test Gain (Test Audio)") && told[0].contains("not installed"));
        assert!(trouble(&effect).unwrap().message().contains("Test Gain is not installed"));
        assert_eq!(s.execute("audioUnits.status", json!({})).unwrap()["missing"][0]["name"], json!("Test Gain"));
        let out = dir.path().join("out.wav").to_string_lossy().into_owned();
        let r = s.execute("file.exportMedia", json!({"path": out, "format": "wav", "wait": true})).unwrap();
        let warnings = r["result"]["warnings"].to_string();
        assert!(warnings.contains("Test Gain is not installed"), "{r}");
        // saved again without it, then installed: everything is there
        s.execute("file.saveAs", json!({"path": file})).unwrap();
        install(&ALL);
        let mut s = Session::default();
        s.execute("file.open", json!({"path": file})).unwrap();
        s.poll_persistence();
        assert!(errors(&mut s).is_empty() && trouble(clip(&s).effects.last().unwrap()).is_none());
        assert_eq!(clip(&s).effects.last().unwrap(), &effect);
        assert_eq!(sound(&s), half);
        let r = s.execute("file.exportMedia", json!({"path": out, "format": "wav", "wait": true, "overwrite": true})).unwrap();
        assert!(r["result"]["warnings"].is_null(), "{r}");
    });
}

#[test]
fn a_plug_in_that_fails_is_named_once_until_it_is_tried_again() {
    with(&ALL, || {
        let mut s = demo();
        let plain = sound(&s);
        add(&mut s, BROKEN);
        assert_eq!(sound(&s), plain);
        s.poll_persistence();
        assert!(errors(&mut s)[0].starts_with("Broken One sent sound that is not valid"));
        let effect = clip(&s).effects.last().unwrap().clone();
        assert!(trouble(&effect).is_some());
        let mix_again = |s: &mut Session| {
            let provider = s.media.provider(s.project.clone(), s.services.clone());
            filmcraft_render::audio::mix_sequence(&s.project, s.active_sequence().unwrap(), 77_000, 4_800, &provider);
            s.poll_persistence();
        };
        mix_again(&mut s);
        assert!(errors(&mut s).is_empty(), "said once");
        assert_eq!(s.execute("audioUnits.retry", json!({})).unwrap()["retried"], json!([BROKEN]));
        assert!(trouble(&effect).is_none());
        mix_again(&mut s);
        assert_eq!(errors(&mut s).len(), 1, "and again after a new chance");
    });
}
