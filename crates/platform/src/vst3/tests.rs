//! Real VST3 plug-ins on real sound: samples of Steinberg's SDK, and one that misbehaves on request.
//!
//! They are built outside the repository by `tests/plug-ins/build.sh`, and found through
//! `SUTRA_VST3_PATH`. Without them these tests say that they were skipped and check nothing.

use std::path::PathBuf;
use std::sync::{Arc, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use filmcraft_project::effect::plugin::{self, PluginState};
use filmcraft_project::{EffectInstance, ParamKind, ParamValue, Project, find_effect};
use filmcraft_render::audio_fx::plugins::{self, Mode, ParamEvent, PluginConfig, PluginError, PluginHost, PluginInstance, PluginParamKind};
use filmcraft_render::mixer::LiveMix;

use super::{PATH_VARIABLE, Vst3};
use crate::audio_plugins::AudioPlugins;
use crate::plugin_process::tests::{ONE, use_test_program};

use crate::audio_units::tests::support::{Rig, kf, noise};

/// "Test Bench" of `tests/plug-ins/vst3/bench.cpp`: gain p7, action p11, delay p13, level p17, fixed p23, echo p29.
const BENCH: &str = "vst3:53757472614D6F74696F6E5462656E63";
const CRASH: u32 = 1;
const HANG: u32 = 2;
const NAN: u32 = 3;
const SLOW: u32 = 4;
const FAIL: u32 = 5;

fn folder() -> Option<PathBuf> {
    let dir = std::env::var_os(PATH_VARIABLE).map(PathBuf::from).filter(|d| d.join("Test Bench.vst3").is_dir());
    if dir.is_none() {
        println!("SKIPPED: build the plug-ins with tests/plug-ins/build.sh and set {PATH_VARIABLE}");
    }
    dir
}

fn host() -> Option<Vst3> {
    use_test_program();
    Some(Vst3::new(vec![folder()?], None, Vec::new()))
}

/// The plug-ins as those of the program, to one test at a time.
fn alone() -> Option<MutexGuard<'static, ()>> {
    let g = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    plugins::set_host(Some(Arc::new(AudioPlugins::with_vst3(host()?))));
    Some(g)
}

fn effect(id: &str) -> EffectInstance {
    find_effect(id).unwrap_or_else(|| panic!("{id}: {:?}", plugins::unopened(id))).instance()
}

fn bench(params: &[(&str, ParamValue)]) -> EffectInstance {
    let mut e = effect(BENCH);
    for (p, v) in params {
        e.params.get_mut(*p).unwrap_or_else(|| panic!("no {p}")).value = v.clone();
    }
    e
}

fn click(i: i64, _: usize) -> f32 {
    if i == 24_000 { 0.5 } else { 0.0 }
}

fn peak(x: &[f32]) -> (usize, f32) {
    x.iter().enumerate().fold((0, 0.0), |m, (i, s)| if s.abs() > m.1 { (i, s.abs()) } else { m })
}

fn db(x: f64) -> f32 {
    10f64.powf(x / 20.0) as f32
}

/// The largest difference between `out` and `gain` times the noise that starts at sample `from`.
fn off(out: &[f32], from: i64, channel: usize, gain: impl Fn(i64) -> f32) -> f32 {
    (from..).zip(out).map(|(i, y)| (y - noise(i, channel) * gain(i)).abs()).fold(0.0, f32::max)
}

#[test]
fn the_plug_ins_of_a_folder_are_listed_without_instruments_and_remembered() {
    let Some(dir) = folder() else { return };
    use_test_program();
    let kept = tempfile::tempdir().unwrap();
    let file = kept.path().join("deep/list.json");
    std::fs::create_dir_all(kept.path().join("more/Broken.vst3/Contents/MacOS")).unwrap();
    let folders = vec![dir, kept.path().join("more")];
    let first = Vst3::new(folders.clone(), Some(file.clone()), Vec::new());
    first.list();
    let started = Instant::now();
    while first.searching() && started.elapsed() < Duration::from_secs(60) {
        std::thread::sleep(Duration::from_millis(10));
    }
    println!("first search {:?}", started.elapsed());
    let list = first.list();
    let b = list.iter().find(|i| i.id == BENCH).expect("the test bench");
    assert_eq!((b.name.as_str(), b.maker.as_str(), b.version.as_str()), ("Test Bench", "Sutra Motion Tests", "1.2.3"));
    let named = |n: &str| list.iter().any(|i| i.name.contains(n));
    assert!(named("ADelay") && named("mda Delay") && named("mda Limiter"), "{list:?}");
    assert!(!named("mda JX10") && !named("mda Piano"), "instruments are not effects");
    let bad = first.unreadable();
    assert!(bad.len() == 1 && bad[0].0.ends_with("Broken.vst3") && !bad[0].1.is_empty(), "{bad:?}");
    // the second start asks no plug-in: it is there at once
    let second = Vst3::new(folders, Some(file), Vec::new());
    assert_eq!(second.list(), list);
    assert!(!second.searching() && second.unreadable() == bad);
}

#[test]
fn every_effect_of_the_samples_opens_and_describes_itself() {
    let Some(_g) = alone() else { return };
    let host = host().unwrap();
    host.rescan();
    for i in host.list() {
        let started = Instant::now();
        let d = match host.describe(&i.id, None) {
            Ok(d) => d,
            Err(e) => panic!("{} {e}", i.name),
        };
        assert!(d.separate_process && !d.state.is_empty(), "{}", i.name);
        for p in &d.params {
            assert!(!p.label.is_empty(), "{}: {p:?}", i.name);
            match &p.kind {
                PluginParamKind::Number { min, max, .. } => assert!(min < max && (*min - 1e-6..=*max + 1e-6).contains(&p.value), "{}: {p:?}", i.name),
                PluginParamKind::Switch => assert!(p.value == 0.0 || p.value == 1.0, "{}: {p:?}", i.name),
                PluginParamKind::Choice(names) => assert!(names.len() > 1 && (p.value as usize) < names.len(), "{}: {p:?}", i.name),
            }
        }
        let first = d.params.last().map(|p| format!("{} = {:.2} {:?}", p.label, p.value, p.kind)).unwrap_or_default();
        println!(
            "{:<22} {:>2} params, {} presets, {:>3} ms  {}",
            i.name,
            d.params.len(),
            d.presets.len(),
            started.elapsed().as_millis(),
            first.chars().take(90).collect::<String>()
        );
    }
}

#[test]
fn a_gain_is_exact_on_a_clip_and_on_a_track() {
    let Some(_g) = alone() else { return };
    let def = find_effect(BENCH).unwrap();
    assert_eq!(def.category, plugin::VST3);
    let gain = def.params.iter().find(|p| p.id == "p7").unwrap();
    assert!(gain.animatable && matches!(gain.kind, ParamKind::Float { unit: "dB", min: -60.0, max: 12.0, .. }), "{gain:?}");
    assert!(def.params.iter().find(|p| p.id == "p11").is_some_and(|p| p.group == Some("Trouble")), "its unit is the group");
    assert!(!def.params.iter().any(|p| p.id == "p19"), "a meter is not a setting");
    assert!(!def.params.iter().find(|p| p.id == "p23").unwrap().animatable);
    for on_track in [false, true] {
        let mut r = Rig::new(&[noise]);
        let e = bench(&[("p7", ParamValue::Float(-6.0))]);
        if on_track {
            r.track(0).effects.push(e)
        } else {
            r.track(0).items[0].effects.push(e)
        }
        for (c, out) in r.mix(10_000, 9_600).iter().enumerate() {
            let e = off(out, 10_000, c, |_| db(-6.0));
            assert!(e < 1e-5, "off by {e} (on the track: {on_track})");
        }
    }
    assert!(plugins::problems().is_empty(), "{:?}", plugins::problems());
}

#[test]
fn a_keyframed_gain_moves_and_playback_is_the_export() {
    let Some(_g) = alone() else { return };
    let mut r = Rig::new(&[noise]);
    let mut e = bench(&[]);
    e.params.get_mut("p7").unwrap().keyframes = vec![kf(12_000, 0.0), kf(36_000, -24.0)];
    r.track(0).items[0].effects.push(e);
    let n = 48_000;
    let export = r.mix_cut(0, n, &[1_601, 1_602, 1_601], None);
    assert!(off(&export[0][..11_000], 0, 0, |_| 1.0) < 1e-4 && off(&export[0][37_000..], 37_000, 0, |_| db(-24.0)) < 1e-4);
    // halfway in between, within the steps the mixer moves a parameter in
    let middle = |i: i64| db(-24.0 * (i - 12_000) as f64 / 24_000.0);
    assert!(off(&export[0][20_000..28_000], 20_000, 0, middle) < 0.02);
    let live = LiveMix::new();
    assert!(export == r.mix_cut(0, n, &[1_024], Some(&live)), "playback differs from the export");
    assert!(export == r.mix_cut(0, n, &[333, 64, 5_000], None), "the sound depends on the size of the requests");
    assert!(plugins::problems().is_empty(), "{:?}", plugins::problems());
}

#[test]
fn the_delay_of_a_plug_in_itself_is_made_up_for() {
    let Some(_g) = alone() else { return };
    for delay in [1.0, 700.0, 4_000.0] {
        let mut r = Rig::new(&[click]);
        r.track(0).items[0].effects.push(bench(&[("p13", ParamValue::Float(delay))]));
        let [l, _] = r.mix(20_000, 6_000);
        assert!(peak(&l).0 + 20_000 == 24_000 && (peak(&l).1 - 0.5).abs() < 1e-6, "a latency of {delay}: {:?}", peak(&l));
    }
}

#[test]
fn an_echo_comes_at_its_time_also_when_playback_starts_after_the_sound() {
    let Some(_g) = alone() else { return };
    let id = plugins::host().unwrap().list().into_iter().find(|i| i.name.contains("ADelay")).unwrap().id;
    let mut e = effect(&id);
    let delay = find_effect(&id).unwrap().params.iter().find(|p| p.label.contains("Delay")).unwrap();
    let ParamKind::Float { min, max, .. } = delay.kind else { panic!("{delay:?}") };
    // the sample counts from 0 to 1 second
    e.params.get_mut(delay.id).unwrap().value = ParamValue::Float(min + (max - min) * 0.25);
    let mut r = Rig::new(&[click]);
    r.track(0).items[0].effects.push(e);
    // ADelay says that it has no tail, so it is only right from before the sound on
    let [l, _] = r.mix(20_000, 24_000);
    assert!((peak(&l).0 as i64 + 20_000 - 36_000).abs() <= 48 && peak(&l).1 > 0.1, "{:?}", peak(&l));
    // one that says how long it rings is run ahead for that long
    let mut r = Rig::new(&[click]);
    r.track(0).items[0].effects.push(bench(&[("p29", ParamValue::Float(12_000.0))]));
    let [l, _] = r.mix(30_000, 12_000);
    assert!(peak(&l).0 + 30_000 == 36_000 && (peak(&l).1 - 0.5).abs() < 1e-6, "{:?}", peak(&l));
}

#[test]
fn settings_survive_saving_and_another_plug_ins_are_refused() {
    let Some(_g) = alone() else { return };
    let (first, second) = (host().unwrap(), host().unwrap());
    let saved = first.save_state(BENCH, &PluginState::default(), &[("p7".into(), -12.5), ("p13".into(), 77.0), ("p23".into(), 1.0)]).unwrap();
    let text = serde_json::to_string(&PluginState::new(&saved).unwrap()).unwrap();
    let back: PluginState = serde_json::from_str(&text).unwrap();
    let d = second.describe(BENCH, Some(&back)).unwrap();
    let now = |id: &str| d.params.iter().find(|p| p.id == id).unwrap().value;
    assert!((now("p7") + 12.5).abs() < 1e-3 && now("p13") == 77.0 && now("p23") == 1.0, "{:?}", d.params);
    let delay = first.list().into_iter().find(|i| i.name.contains("ADelay")).unwrap().id;
    for bad in [first.describe(&delay, None).unwrap().state, b"not settings".to_vec()] {
        assert!(matches!(second.describe(BENCH, PluginState::new(&bad).as_ref()), Err(PluginError::Unsupported(_))));
    }
    // and in a project: the same sound after it is opened with a plug-in system that knows nothing yet
    let mut r = Rig::new(&[noise]);
    r.track(0).items[0].effects.push(bench(&[("p7", ParamValue::Float(-9.0)), ("p17", ParamValue::Float(-3.0))]));
    let before = r.mix(30_000, 9_600);
    assert!(off(&before[0], 30_000, 0, |_| db(-12.0)) < 2e-3, "the level in decibels counts too");
    let text = serde_json::to_string(&r.p).unwrap();
    plugins::set_host(Some(Arc::new(AudioPlugins::with_vst3(host().unwrap()))));
    r.p = serde_json::from_str::<Project>(&text).unwrap();
    assert!(r.mix(30_000, 9_600) == before);
}

#[test]
fn the_programs_of_a_plug_in_are_its_presets() {
    let Some(_g) = alone() else { return };
    let host = host().unwrap();
    host.rescan();
    let id = host.list().into_iter().find(|i| i.name.to_lowercase().replace([' ', '-'], "").contains("programchange")).expect("the sample").id;
    let d = host.describe(&id, None).unwrap();
    assert!(d.presets.len() > 1, "{:?}", d.presets);
    let last = host.describe_preset(&id, d.presets.len() - 1).unwrap();
    assert_ne!(last.params, d.params, "the preset changed nothing");
    assert!(matches!(host.describe_preset(&id, d.presets.len()), Err(PluginError::Unsupported(_))));
}

fn open(host: &Vst3, channels: usize, params: &[(String, f32)], mode: Mode) -> Result<Box<dyn PluginInstance>, PluginError> {
    let state = PluginState::default();
    host.create(&PluginConfig { id: BENCH, sample_rate: 48_000, channels, block: 512, state: &state, params, mode, wait: Duration::from_secs(20) })
}

#[test]
fn mono_goes_through_a_stereo_plug_in_and_surround_is_refused_in_words() {
    let Some(_g) = alone() else { return };
    let host = host().unwrap();
    let mut mono = open(&host, 1, &[("p7".into(), -6.0)], Mode::Offline).unwrap();
    let input = vec![(0..512).map(|i| noise(i, 0)).collect::<Vec<f32>>()];
    let mut out = vec![vec![0.0; 512]];
    mono.render(&input, &[], &mut out, Duration::from_secs(5)).unwrap();
    assert!(off(&out[0], 0, 0, |_| db(-6.0)) < 1e-6);
    // a change inside the block counts from its sample
    let events = [ParamEvent { offset: 100, param: mono.params().iter().position(|p| p == "p7").unwrap(), value: 0.0 }];
    mono.render(&input, &events, &mut out, Duration::from_secs(5)).unwrap();
    assert!(off(&out[0], 0, 0, |i| if i < 100 { db(-6.0) } else { 1.0 }) < 1e-6);
    let Err(PluginError::Unsupported(why)) = open(&host, 6, &[], Mode::Offline) else { panic!("six channels were taken") };
    assert!(why.contains('6'), "{why}");
}

#[test]
fn a_crash_a_hang_and_nonsense_leave_the_sound_as_it_was() {
    let Some(_g) = alone() else { return };
    for (action, error) in
        [(CRASH, PluginError::Crashed), (NAN, PluginError::NotFinite), (FAIL, PluginError::Failed(String::new())), (HANG, PluginError::TimedOut)]
    {
        plugins::retry(BENCH);
        let mut r = Rig::new(&[noise]);
        r.track(0).items[0].effects.push(bench(&[("p11", ParamValue::Choice(action))]));
        let started = Instant::now();
        // a hang is only waited for as long as playback can
        let mode = if action == HANG { Mode::Playback } else { Mode::Offline };
        let out = plugins::with_mode(mode, || r.mix(0, 9_600));
        assert!(off(&out[0], 0, 0, |_| 1.0) < 1e-6, "action {action}: the sound without the plug-in");
        let p = plugins::problems().into_iter().find(|p| p.id == BENCH).unwrap_or_else(|| panic!("action {action} was not noticed"));
        assert_eq!(std::mem::discriminant(&p.error), std::mem::discriminant(&error), "{p:?}");
        println!("{}  ({:?})", p.message(), started.elapsed());
        assert!(started.elapsed() < Duration::from_secs(20));
    }
    // in the middle of the clip: heard up to the block that takes it down, and in time from there on
    plugins::retry(BENCH);
    let mut e = bench(&[("p7", ParamValue::Float(-6.0)), ("p13", ParamValue::Float(700.0))]);
    let (mut before, mut after) = (kf(0, 0.0), kf(9_600, 0.0));
    (before.value, after.value) = (ParamValue::Choice(0), ParamValue::Choice(CRASH));
    e.params.get_mut("p11").unwrap().keyframes = vec![before, after];
    let mut r = Rig::new(&[noise]);
    r.track(0).items[0].effects.push(e);
    let out = r.mix(0, 24_000);
    assert!(off(&out[0][..8_000], 0, 0, |_| db(-6.0)) < 1e-5, "not heard before the crash");
    assert!(off(&out[0][12_000..], 12_000, 0, |_| 1.0) < 1e-6, "the sound without it is not in time");
    assert!(plugins::problems()[0].bypassed(), "{:?}", plugins::problems());
    // and with a new chance and other settings it plays again
    plugins::retry(BENCH);
    let mut r = Rig::new(&[noise]);
    r.track(0).items[0].effects.push(bench(&[("p7", ParamValue::Float(-6.0))]));
    assert!(off(&r.mix(0, 4_800)[0], 0, 0, |_| db(-6.0)) < 1e-5);
}

#[test]
fn a_plug_in_that_is_too_slow_is_left_out_while_playing_only() {
    let Some(_g) = alone() else { return };
    let mut r = Rig::new(&[noise]);
    r.track(0).items[0].effects.push(bench(&[("p11", ParamValue::Choice(SLOW)), ("p7", ParamValue::Float(-6.0))]));
    let live = LiveMix::new();
    let out = plugins::with_mode(Mode::Playback, || r.mix_cut(0, 48_000, &[1_024], Some(&live)));
    assert!(off(&out[0][40_000..], 40_000, 0, |_| 1.0) < 1e-6, "still heard at the end");
    assert!(plugins::problems().iter().any(|p| p.error == PluginError::TooSlow), "{:?}", plugins::problems());
    assert!(off(&r.mix(0, 4_800)[0], 0, 0, |_| db(-6.0)) < 1e-5, "an export waits for it");
}

#[test]
fn a_block_costs_a_small_part_of_its_length_and_a_second_opening_is_quick() {
    let Some(_g) = alone() else { return };
    let host = host().unwrap();
    drop(open(&host, 2, &[], Mode::Offline).unwrap());
    let started = Instant::now();
    let mut p = open(&host, 2, &[], Mode::Playback).unwrap();
    let opened = started.elapsed();
    let input = vec![vec![0.25; 512]; 2];
    let mut out = input.clone();
    let blocks = 2_000;
    let started = Instant::now();
    for _ in 0..blocks {
        p.render(&input, &[], &mut out, Duration::from_secs(1)).unwrap();
    }
    let each = started.elapsed() / blocks;
    println!("opened again in {opened:?}; {each:?} for a block of {:?}", Duration::from_secs_f64(512.0 / 48_000.0));
    assert!(each < Duration::from_millis(5), "{each:?}");
}
