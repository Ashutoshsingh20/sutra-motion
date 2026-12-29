//! The Audio Units every Mac has, run on real sound.
//!
//! One test at a time: the plug-in system belongs to the whole program, and two of the tests stop
//! the helper process that macOS runs the plug-ins of this program in.

use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use filmcraft_project::effect::plugin::{self, AudioUnitId, PluginState};
use filmcraft_project::{EffectInstance, Param, ParamKind, ParamValue, Project, find_effect};
use filmcraft_render::audio_fx::plugins::{self, Mode, PluginConfig, PluginError, PluginHost, PluginInstance, PluginParamKind};
use filmcraft_render::mixer::LiveMix;
use filmcraft_render::{SourceMap, mixer};

use super::unit::{RawParam, Unit};
use super::{AudioUnits, host};

#[path = "../../../render/tests/support/mixer.rs"]
pub(crate) mod support;
use support::{Rig, kf, noise};

const LOWPASS: &str = "au:aufx:lpas:appl";
const DELAY: &str = "au:aufx:dely:appl";
const EQ: &str = "au:aufx:nbeq:appl";
const REVERB: &str = "au:aufx:mrev:appl";
const DYNAMICS: &str = "au:aufx:dcmp:appl";

/// The real plug-ins, to one test at a time, with no problems left over from another.
fn alone() -> MutexGuard<'static, ()> {
    let g = crate::plugin_process::tests::ONE.lock().unwrap_or_else(PoisonError::into_inner);
    super::register();
    g
}

fn effect(id: &str, params: &[(&str, f64)]) -> EffectInstance {
    let mut e = find_effect(id).unwrap_or_else(|| panic!("{id}: {:?}", plugins::unopened(id))).instance();
    for (p, v) in params {
        e.params.get_mut(*p).unwrap_or_else(|| panic!("{id} has no {p}")).value = ParamValue::Float(*v);
    }
    e
}

fn tone(i: i64, hz: f64, level: f64) -> f64 {
    level * (std::f64::consts::TAU * hz * i as f64 / 48_000.0).sin()
}

fn two_tones(i: i64, _: usize) -> f32 {
    (tone(i, 200.0, 0.25) + tone(i, 8_000.0, 0.25)) as f32
}

/// The level of one frequency in `x`, which starts at sample `from`.
fn level(x: &[f32], from: i64, hz: f64) -> f64 {
    let (mut re, mut im) = (0.0, 0.0);
    for (i, s) in x.iter().enumerate() {
        let a = std::f64::consts::TAU * hz * (from + i as i64) as f64 / 48_000.0;
        re += f64::from(*s) * a.cos();
        im += f64::from(*s) * a.sin();
    }
    2.0 * (re * re + im * im).sqrt() / x.len() as f64
}

fn click(i: i64, _: usize) -> f32 {
    if i == 24_000 { 0.5 } else { 0.0 }
}

fn peak(x: &[f32]) -> (usize, f32) {
    x.iter().enumerate().fold((0, 0.0), |m, (i, s)| if s.abs() > m.1 { (i, s.abs()) } else { m })
}

#[test]
fn the_effects_of_this_mac_are_listed_once_with_name_and_maker() {
    let _g = alone();
    let list = AudioUnits::default().list();
    let low = list.iter().find(|i| i.id == LOWPASS).expect("every Mac has AULowpass");
    assert_eq!((low.name.as_str(), low.maker.as_str()), ("AULowpass", "Apple"));
    assert!(low.version.split('.').count() == 3 && low.version != "0.0.0", "{}", low.version);
    let mut ids: Vec<_> = list.iter().map(|i| i.id.clone()).collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), list.len());
    assert!(ids.iter().all(|id| AudioUnitId::parse(id).is_some_and(|a| a.effect_id() == *id)));
    // nothing that sends sound over the network
    assert!(host::LEFT_OUT.iter().all(|id| !ids.iter().any(|i| i == id) && find_effect(id).is_none()));
}

/// Opens each of Apple's own effects: a mistake in reading a property shows up in one of them.
#[test]
fn every_effect_of_apple_can_be_opened_and_understood() {
    let _g = alone();
    let host = AudioUnits::default();
    let mut presets = 0;
    for i in host.list().iter().filter(|i| i.id.ends_with(":appl")) {
        let d = host.describe(&i.id, None).unwrap_or_else(|e| panic!("{} {e}", i.name));
        assert!(d.separate_process, "{} runs inside this process", i.name);
        assert!(!d.state.is_empty() && d.latency_seconds < 10.0, "{}", i.name);
        presets += d.presets.iter().filter(|p| !p.is_empty()).count();
        for p in &d.params {
            assert!(!p.label.is_empty() && !p.label.contains('\0'), "{}: {p:?}", i.name);
            match &p.kind {
                PluginParamKind::Number { min, max, .. } => assert!(min < max && (*min..=*max).contains(&p.value), "{}: {p:?}", i.name),
                PluginParamKind::Switch => assert!(p.value == 0.0 || p.value == 1.0, "{}: {p:?}", i.name),
                PluginParamKind::Choice(names) => assert!(names.len() > 1 && p.value >= 0.0 && (p.value as usize) < names.len(), "{}: {p:?}", i.name),
            }
        }
        println!(
            "{:<24} {:>3} parameters, latency {:.4} s, tail {:.3} s, {} presets",
            i.name,
            d.params.len(),
            d.latency_seconds,
            d.tail_seconds,
            d.presets.len()
        );
    }
    assert!(presets > 0, "no effect named a preset");
    let def = find_effect(LOWPASS).unwrap();
    let cutoff = def.params.iter().find(|p| p.label == "Cutoff Frequency").expect("its cutoff");
    assert!(cutoff.animatable && matches!(cutoff.kind, ParamKind::Float { unit: "Hz", min, max, .. } if min < 100.0 && max > 20_000.0), "{cutoff:?}");
}

#[test]
fn a_low_pass_removes_the_high_tone_and_keeps_the_low_one() {
    let _g = alone();
    let low = effect(LOWPASS, &[("p0", 1_000.0)]);
    for on_track in [false, true] {
        let mut r = Rig::new(&[two_tones]);
        if on_track {
            r.track(0).effects.push(low.clone());
        } else {
            r.track(0).items[0].effects.push(low.clone());
        }
        let n = 24_000;
        for out in r.mix(24_000, n) {
            let (a, b) = (level(&out, 24_000, 200.0), level(&out, 24_000, 8_000.0));
            assert!((a / 0.25 - 1.0).abs() < 0.1, "200 Hz stays: {a} (on the track: {on_track})");
            assert!(b < 0.25 / 30.0, "8 kHz goes: {b} (on the track: {on_track})");
        }
    }
    assert!(plugins::problems().is_empty(), "{:?}", plugins::problems());
}

#[test]
fn playback_and_export_are_the_same_sound_however_it_is_requested() {
    let _g = alone();
    let mut r = Rig::new(&[noise, two_tones]);
    let mut moving = effect(LOWPASS, &[]);
    moving.params.get_mut("p0").unwrap().keyframes = vec![kf(4_000, 12_000.0), kf(60_000, 300.0)];
    r.track(0).items[0].effects.push(moving);
    r.track(1).effects.push(effect(DYNAMICS, &[]));
    r.track(1).effects.push(effect(DELAY, &[("p1", 0.05)]));
    let n = 72_000;
    let export = r.mix_cut(0, n, &[1_601, 1_602, 1_601], None);
    let live = LiveMix::new();
    assert!(export == r.mix_cut(0, n, &[1_024], Some(&live)), "playback differs from the export");
    assert!(export == r.mix_cut(0, n, &[333, 64, 5_000], None), "the sound depends on the size of the requests");
    assert!(plugins::problems().is_empty(), "{:?}", plugins::problems());
}

#[test]
fn a_keyframed_cutoff_moves_during_the_clip() {
    let _g = alone();
    let mut r = Rig::new(&[two_tones]);
    let mut e = effect(LOWPASS, &[]);
    e.params.get_mut("p0").unwrap().keyframes = vec![kf(0, 20_000.0), kf(48_000, 20_000.0), kf(48_480, 500.0)];
    r.track(0).items[0].effects.push(e);
    let [l, _] = r.mix(0, 96_000);
    let (open, closed) = (level(&l[24_000..43_200], 24_000, 8_000.0), level(&l[57_600..76_800], 57_600, 8_000.0));
    assert!(open > 0.2 && closed < open / 50.0, "8 kHz before {open} and after {closed}");
}

#[test]
fn a_delay_puts_the_echo_at_the_time_that_was_set() {
    let _g = alone();
    // all wet, a quarter of a second, no repeats
    let echo = effect(DELAY, &[("p0", 100.0), ("p1", 0.25), ("p2", 0.0), ("p3", 24_000.0)]);
    let mut r = Rig::new(&[click]);
    r.track(0).effects.push(echo);
    let [l, _] = r.mix(20_000, 24_000);
    let (at, high) = peak(&l);
    assert!((at as i64 + 20_000 - (24_000 + 12_000)).abs() <= 2 && high > 0.1, "echo of {high} at sample {}", at + 20_000);
    // starting between the click and its echo still plays the echo: the tail is warmed up
    let [l, _] = r.mix(30_000, 12_000);
    assert!((peak(&l).0 as i64 + 30_000 - 36_000).abs() <= 2 && peak(&l).1 > 0.1, "{:?}", peak(&l));
    // and going back to before the click plays nothing of what was heard before
    let [l, _] = r.mix(0, 12_000);
    assert!(peak(&l).1 < 1e-6, "{:?}", peak(&l));
}

/// AUPeakLimiter looks 2 ms ahead and AUDynamicsProcessor 5 ms: both say so, and the mixer makes up for it.
#[test]
fn the_delay_of_a_plug_in_itself_is_made_up_for() {
    let _g = alone();
    for id in ["au:aufx:lmtr:appl", DYNAMICS] {
        for on_track in [false, true] {
            let mut r = Rig::new(&[click, click]);
            let e = effect(id, &[]);
            if on_track {
                r.track(0).effects.push(e)
            } else {
                r.track(0).items[0].effects.push(e)
            }
            r.track(1).muted = true;
            for start in [20_000, 23_990] {
                let [l, _] = r.mix(start, 6_000);
                assert_eq!(peak(&l).0 as i64 + start, 24_000, "{id} (on the track: {on_track}, from {start})");
            }
        }
    }
}

#[test]
fn settings_survive_saving_and_opening_with_a_newly_started_plug_in_system() {
    let _g = alone();
    let first = AudioUnits::default();
    let plain = first.describe(REVERB, None).unwrap();
    let pick = plain.presets.iter().position(|p| p.contains("Cathedral")).expect("a preset with a long tail");
    let preset = first.describe_preset(REVERB, pick).unwrap();
    assert!(preset.params.iter().zip(&plain.params).any(|(a, b)| a.value != b.value), "the preset changed nothing");
    let state = PluginState::new(&preset.state).unwrap();
    // with a parameter changed on top, saved, and read by a second instance of everything
    let saved = first.save_state(REVERB, &state, &[("p0".into(), 80.0)]).unwrap();
    let text = serde_json::to_string(&PluginState::new(&saved).unwrap()).unwrap();
    let back: PluginState = serde_json::from_str(&text).unwrap();
    let again = AudioUnits::default().describe(REVERB, Some(&back)).unwrap();
    for (a, b) in again.params.iter().zip(&preset.params) {
        let want = if a.id == "p0" { 80.0 } else { b.value };
        assert!((a.value - want).abs() < 1e-3, "{}: {} instead of {want}", a.label, a.value);
    }
    // a change made last is always in the settings, though it reaches the plug-in on its own time
    for v in 10..30 {
        let saved = PluginState::new(&first.save_state(REVERB, &state, &[("p0".into(), v as f32)]).unwrap());
        assert_eq!(first.describe(REVERB, saved.as_ref()).unwrap().params[0].value, f64::from(v));
    }
    // settings of another plug-in, and something that is no settings at all
    for bad in [first.describe(LOWPASS, None).unwrap().state, b"not a property list".to_vec(), Vec::from(*b"bplist00")] {
        assert!(matches!(first.describe(REVERB, PluginState::new(&bad).as_ref()), Err(PluginError::Unsupported(_) | PluginError::Failed(_))));
    }
}

#[test]
fn a_saved_effect_sounds_the_same_after_the_project_is_opened_again() {
    let _g = alone();
    let mut r = Rig::new(&[two_tones]);
    r.track(0).items[0].effects.push(effect(EQ, &[]));
    r.track(0).effects.push(effect(LOWPASS, &[("p0", 700.0), ("p1", 6.0)]));
    let before = r.mix(30_000, 9_600);
    let text = serde_json::to_string(&r.p).unwrap();
    assert!(text.contains("AULowpass"));
    // a plug-in system that has opened nothing yet
    super::register();
    let p: Project = serde_json::from_str(&text).unwrap();
    assert_eq!(p, r.p);
    r.p = p;
    assert!(r.mix(30_000, 9_600) == before);
}

#[test]
fn scrubbing_never_opens_a_plug_in_for_the_first_time() {
    let _g = alone();
    let host = AudioUnits::default();
    let state = PluginState::default();
    let ask = |mode| {
        host.create(&PluginConfig { id: LOWPASS, sample_rate: 48_000, channels: 2, block: 512, state: &state, params: &[], mode, wait: Duration::from_secs(5) })
    };
    let started = Instant::now();
    assert!(matches!(ask(Mode::Scrub), Err(PluginError::TimedOut)) && started.elapsed() < Duration::from_millis(20));
    assert!(ask(Mode::Playback).is_ok() && ask(Mode::Scrub).is_ok(), "once it is known, scrubbing uses it");
}

fn open(host: &AudioUnits, id: &str, sample_rate: u32, channels: usize, params: &[(String, f32)]) -> Result<Box<dyn PluginInstance>, PluginError> {
    let state = PluginState::default();
    host.create(&PluginConfig { id, sample_rate, channels, block: 512, state: &state, params, mode: Mode::Offline, wait: Duration::from_secs(20) })
}

#[test]
fn mono_stereo_surround_and_other_sample_rates() {
    let _g = alone();
    let host = AudioUnits::default();
    for (rate, channels) in [(48_000, 1), (48_000, 2), (48_000, 6), (44_100, 2), (96_000, 2), (22_050, 1)] {
        // past the highest cutoff of the low rates: held to what the plug-in takes there
        let mut u = open(&host, LOWPASS, rate, channels, &[("p0".into(), 20_000.0)]).unwrap_or_else(|e| panic!("{rate} Hz, {channels} channels: {e}"));
        let mut out = vec![vec![0.0; 512]; channels];
        let hz = 300.0;
        for block in 0..20 {
            let x = |c: usize, i: usize| (c + 1) as f32 * 0.1 * (std::f32::consts::TAU * hz * (block * 512 + i) as f32 / rate as f32).sin();
            let input: Vec<Vec<f32>> = (0..channels).map(|c| (0..512).map(|i| x(c, i)).collect()).collect();
            u.render(&input, &[], &mut out, Duration::from_secs(5)).unwrap();
        }
        // each channel comes out as itself
        for (c, y) in out.iter().enumerate() {
            let want = (c + 1) as f32 * 0.1;
            assert!((peak(y).1 / want - 1.0).abs() < 0.1, "{rate} Hz, channel {c} of {channels}: {} for {want}", peak(y).1);
        }
    }
}

#[test]
fn sound_that_is_not_a_number_does_not_stay_in_the_mix() {
    static BAD: AtomicBool = AtomicBool::new(false);
    fn broken(i: i64, c: usize) -> f32 {
        match i {
            10_000 if BAD.load(Ordering::Relaxed) => f32::NAN,
            10_001 if BAD.load(Ordering::Relaxed) => f32::INFINITY,
            _ => two_tones(i, c),
        }
    }
    let _g = alone();
    for id in [LOWPASS, DELAY, EQ, REVERB, DYNAMICS] {
        let mut r = Rig::new(&[broken]);
        r.track(0).items[0].effects.push(effect(id, &[]));
        BAD.store(true, Ordering::Relaxed);
        let [l, _] = r.mix(0, 48_000);
        BAD.store(false, Ordering::Relaxed);
        assert!(l.iter().all(|x| x.is_finite()), "{id}");
        assert!(peak(&l[24_000..]).1 > 0.05, "{id}: still heard afterwards");
    }
    assert!(plugins::problems().is_empty(), "{:?}", plugins::problems());
}

#[test]
fn a_plug_in_that_is_not_installed_passes_the_sound_and_says_so() {
    let _g = alone();
    let mut r = Rig::new(&[two_tones]);
    let plain = r.mix(9_000, 4_800);
    let mut e = effect(LOWPASS, &[("p0", 500.0)]);
    e.effect = "au:aufx:zzzz:zzzz".into();
    let record = e.plugin.as_mut().unwrap();
    (record.name, record.maker) = ("Studio Filter".into(), "Somebody".into());
    e.params.insert("p7".into(), Param::new(ParamValue::Float(3.0)));
    r.track(0).items[0].effects.push(e.clone());
    assert!(r.mix(9_000, 4_800) == plain, "the sound changed");
    let problems = plugins::problems();
    assert_eq!((problems[0].name.as_str(), &problems[0].error), ("Studio Filter", &PluginError::Missing));
    assert!(e.def().unwrap().name.contains("Studio Filter"));
    assert!(!plugin::is_known("au:aufx:none:none"));
}

/// The process macOS runs this program's plug-ins in. Never the one of another program.
fn helper() -> Option<String> {
    let out = Command::new("launchctl").args(["print", &format!("pid/{}", std::process::id())]).output().ok()?;
    String::from_utf8_lossy(&out.stdout).lines().find_map(|l| {
        let mut words = l.split_whitespace();
        let pid = words.next()?.parse::<u32>().ok().filter(|p| *p > 1)?;
        l.contains("AUHostingService").then(|| pid.to_string())
    })
}

fn signal(name: &str, pid: &str) {
    assert!(Command::new("kill").args([name, pid]).status().unwrap().success(), "{name} {pid}");
}

#[test]
fn the_mix_goes_on_when_the_process_of_the_plug_ins_dies() {
    let _g = alone();
    let mut r = Rig::new(&[two_tones]);
    r.track(0).effects.push(effect(LOWPASS, &[("p0", 1_000.0)]));
    let n = 4_096;
    r.mix(0, n);
    let pid = helper().expect("macOS runs the plug-ins of this test in a helper process");
    signal("-KILL", &pid);
    std::thread::sleep(Duration::from_millis(200));
    // the same chain goes on, with the plug-in started again and filtering as before
    let [l, _] = r.mix(n as i64, 48_000);
    assert!(l.iter().all(|x| x.is_finite()));
    let at = n as i64 + 24_000;
    assert!(level(&l[24_000..], at, 8_000.0) < 0.01 && level(&l[24_000..], at, 200.0) > 0.2);
    assert_ne!(helper().expect("a new helper"), pid);
}

#[test]
fn the_mix_goes_on_when_a_plug_in_never_answers() {
    let _g = alone();
    let mut r = Rig::new(&[two_tones]);
    let plain = r.mix_cut(0, 24_576, &[1_024], None);
    r.track(0).effects.push(effect(LOWPASS, &[("p0", 1_000.0)]));
    let live = LiveMix::new();
    r.mix_cut(0, 4_096, &[1_024], Some(&live));
    let pid = helper().expect("a helper process");
    signal("-STOP", &pid);
    let started = Instant::now();
    let [l, _] = r.mix_cut(4_096, 20_480, &[1_024], Some(&live));
    let took = started.elapsed();
    signal("-CONT", &pid);
    assert!(took < Duration::from_secs(4), "it waited more than once: {took:?}");
    assert!(l[2_048..] == plain[0][4_096 + 2_048..], "the sound passes unchanged and in time");
    let p = &plugins::problems()[0];
    assert!(p.error == PluginError::TimedOut && p.message().starts_with("AULowpass stopped responding"), "{p:?}");
    // a new chance, after which it filters again
    plugins::retry(LOWPASS);
    let [l, _] = r.mix_cut(0, 48_000, &[1_024], Some(&live));
    assert!(level(&l[24_000..], 24_000, 8_000.0) < 0.01);
    assert!(plugins::problems().is_empty());
}

#[test]
fn parameters_become_switches_lists_and_numbers() {
    let raw = |unit: u32, min: f32, max: f32, value: f32, names: &[&str]| RawParam {
        number: 12,
        name: "Mode".into(),
        group: None,
        unit,
        custom_unit: None,
        min,
        max,
        value,
        live: true,
        names: names.iter().map(ToString::to_string).collect(),
    };
    // a list that does not start at 0 counts from its first name in the project
    let (p, table) = host::param(&raw(1, 2.0, 4.0, 3.0, &["Low", "Mid", ""]));
    assert_eq!(p.kind, PluginParamKind::Choice(vec!["Low".into(), "Mid".into(), "4".into()]));
    assert_eq!((p.value, table.plugin_value(1.0), table.plugin_value(9.0)), (1.0, 3.0, 4.0));
    assert_eq!(host::param(&raw(2, 0.0, 1.0, 1.0, &[])).0.kind, PluginParamKind::Switch);
    assert!(matches!(host::param(&raw(1, 0.0, 4_000.0, 7.0, &[])).0.kind, PluginParamKind::Number { .. }));
    let (p, table) = host::param(&raw(13, -20.0, 40.0, 0.0, &[]));
    assert!(matches!(&p.kind, PluginParamKind::Number { unit, .. } if unit == "dB"));
    assert_eq!(table.plugin_value(-90.0), -20.0);
}

/// AUPitch starts with a frequency of 0 and says that 10 is the lowest.
#[test]
fn a_value_outside_the_range_of_the_plug_in_itself_is_left_alone() {
    let _g = alone();
    let id = AudioUnitId::parse("au:aufx:tmpt:appl").unwrap();
    let mut u = Unit::open(id, Duration::from_secs(20)).unwrap();
    let odd = u.params().into_iter().find(|p| p.value < p.min).expect("AUPitch has such a value");
    let (shown, table) = host::param(&odd);
    assert_eq!(shown.value, f64::from(odd.min));
    table.give(&mut u, shown.value as f32).unwrap();
    assert_eq!(u.value(odd.number), Some(odd.value));
    table.give(&mut u, odd.min + 5.0).unwrap();
    assert_eq!(u.value(odd.number), Some(odd.min + 5.0));
}

#[test]
fn a_render_call_that_does_not_fit_is_refused() {
    let _g = alone();
    let mut u = Unit::open(AudioUnitId::parse(LOWPASS).unwrap(), Duration::from_secs(20)).unwrap();
    assert!(u.configure(48_000, 0, 512, false).is_err() && u.configure(48_000, 99, 512, false).is_err());
    u.configure(48_000, 2, 512, false).unwrap();
    u.start().unwrap();
    let (short, right) = (vec![vec![0.0; 511]; 2], vec![vec![0.0; 1_024]; 2]);
    let mut out = right.clone();
    assert!(u.render(&short, &mut out, 0, 512).is_err());
    assert!(u.render(&right[..1], &mut out, 0, 512).is_err());
    assert!(u.render(&right, &mut out[..1], 0, 512).is_err());
    assert!(u.render(&right, &mut out, 0, 1_024).is_err(), "more than the largest block");
    assert!(u.render(&right, &mut out, 1_000, 512).is_err());
    assert!(u.render(&right, &mut out, 512, 512).is_ok());
}
