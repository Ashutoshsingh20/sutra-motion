//! Plug-ins in the mix, with a made-up plug-in system that can fail in every way a real one does.

use std::sync::atomic::{AtomicBool, AtomicUsize};
use std::time::Instant;

use filmcraft_project::{Param, find_effect};

use super::*;
use crate::mixer::LiveMix;

use crate::mixer_tests::support::{Rig, kf, noise};

/// What the made-up plug-in does with a block.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Act {
    Gain,
    /// Gain, `usize` samples late.
    Late(usize),
    CrashAt(usize),
    /// Every plug-in goes down with another one's crash, once.
    InterruptAt(usize),
    NanAt(usize),
    Hang,
    Slow,
}

struct Fake {
    act: Act,
    gain: f32,
    ids: Vec<String>,
    line: Vec<Vec<f32>>,
    blocks: usize,
    sr: u32,
    log: Arc<FakeHost>,
}

#[derive(Default)]
struct FakeHost {
    opened: AtomicUsize,
    interrupted: AtomicBool,
    events: Mutex<Vec<(usize, ParamEvent)>>,
}

struct Shared(Arc<FakeHost>);

const GAIN: &str = "au:aufx:gain:test";

fn act_of(id: &str) -> Option<Act> {
    Some(match id {
        GAIN => Act::Gain,
        "au:aufx:late:test" => Act::Late(700),
        "au:aufx:lat2:test" => Act::Late(100),
        "au:aufx:cras:test" => Act::CrashAt(3),
        "au:aufx:intr:test" => Act::InterruptAt(3),
        "au:aufx:nan0:test" => Act::NanAt(3),
        "au:aufx:hang:test" => Act::Hang,
        "au:aufx:slow:test" => Act::Slow,
        _ => return None,
    })
}

impl PluginHost for Shared {
    fn list(&self) -> Vec<PluginInfo> {
        vec![PluginInfo { id: GAIN.into(), name: "Gain".into(), maker: "Test".into(), version: "1.0.0".into() }]
    }
    fn rescan(&self) -> Vec<PluginInfo> {
        self.list()
    }
    fn describe(&self, id: &str, _: Option<&PluginState>) -> Result<PluginDescription, PluginError> {
        act_of(id).ok_or(PluginError::Missing)?;
        let kind = PluginParamKind::Number { min: 0.0, max: 4.0, unit: String::new(), decimals: 2 };
        Ok(PluginDescription {
            info: PluginInfo { id: id.into(), name: format!("Fake {id}"), maker: "Test".into(), version: "1.0.0".into() },
            params: vec![PluginParam { id: "p0".into(), label: "Gain".into(), group: None, kind, value: 0.5, animatable: true }],
            hidden_params: 0,
            state: id.as_bytes().to_vec(),
            presets: Vec::new(),
            latency_seconds: 0.0,
            tail_seconds: 0.0,
            separate_process: true,
        })
    }
    fn describe_preset(&self, id: &str, _: usize) -> Result<PluginDescription, PluginError> {
        self.describe(id, None)
    }
    fn save_state(&self, _: &str, state: &PluginState, _: &[(String, f32)]) -> Result<Vec<u8>, PluginError> {
        Ok(state.bytes().to_vec())
    }
    fn create(&self, c: &PluginConfig) -> Result<Box<dyn PluginInstance>, PluginError> {
        let act = act_of(c.id).ok_or(PluginError::Missing)?;
        self.0.opened.fetch_add(1, Ordering::SeqCst);
        let late = if let Act::Late(n) = act { n } else { 0 };
        let gain = c.params.iter().find(|(id, _)| id == "p0").map_or(1.0, |p| p.1);
        Ok(Box::new(Fake { act, gain, ids: vec!["p0".into()], line: vec![vec![0.0; late]; c.channels], blocks: 0, sr: c.sample_rate, log: self.0.clone() }))
    }
}

impl PluginInstance for Fake {
    fn params(&self) -> &[String] {
        &self.ids
    }
    fn latency(&self) -> usize {
        self.line[0].len()
    }
    fn tail(&self) -> f64 {
        0.0
    }
    fn render(&mut self, input: &[Vec<f32>], events: &[ParamEvent], output: &mut [Vec<f32>], wait: Duration) -> Result<(), PluginError> {
        let block = self.blocks;
        self.blocks += 1;
        match self.act {
            Act::CrashAt(n) if block == n => return Err(PluginError::Crashed),
            Act::InterruptAt(n) if block == n && !self.log.interrupted.swap(true, Ordering::SeqCst) => return Err(PluginError::Interrupted),
            Act::Hang => {
                std::thread::sleep(wait.min(Duration::from_millis(20)));
                return Err(PluginError::TimedOut);
            }
            Act::Slow => std::thread::sleep(Duration::from_secs_f64(2.5 * input[0].len() as f64 / f64::from(self.sr))),
            _ => {}
        }
        self.log.events.lock().unwrap().extend(events.iter().map(|e| (block, *e)));
        let mut next = events.iter().peekable();
        for i in 0..input[0].len() {
            while let Some(e) = next.next_if(|e| e.offset <= i) {
                self.gain = e.value;
            }
            for ((x, y), line) in input.iter().zip(output.iter_mut()).zip(&mut self.line) {
                line.push(x[i] * self.gain);
                y[i] = line.remove(0);
            }
        }
        if self.act == Act::NanAt(block) {
            output[0][5] = f32::NAN;
        }
        Ok(())
    }
}

/// Serialises the tests: the plug-in system belongs to the whole program.
fn with_host<R>(f: impl FnOnce(&FakeHost) -> R) -> R {
    static ONE: Mutex<()> = Mutex::new(());
    let _one = lock(&ONE);
    let host = Arc::new(FakeHost::default());
    set_host(Some(Arc::new(Shared(host.clone()))));
    let r = f(&host);
    set_host(None);
    r
}

fn ramp(n: usize) -> Vec<f32> {
    (0..n).map(|i| 0.1 + (i % 997) as f32 / 2000.0).collect()
}

/// `input` through one effect, requested in blocks of `cut`, with the reported latency removed.
fn run(e: &EffectInstance, input: &[f32], cut: usize, mode: Mode) -> Vec<f32> {
    with_mode(mode, || {
        let mut fx = create(e, Tick::ZERO, 48_000, 2);
        let latency = fx.latency();
        let mut l: Vec<f32> = input.iter().copied().chain(std::iter::repeat_n(0.0, latency)).collect();
        let mut r = l.clone();
        for (l, r) in l.chunks_mut(cut).zip(r.chunks_mut(cut)) {
            apply(fx.as_mut(), e, Tick::ZERO);
            fx.process(&mut [l, r]);
        }
        l.drain(..latency);
        l
    })
}

fn effect(id: &str) -> EffectInstance {
    find_effect(id).unwrap().instance()
}

#[test]
fn a_plug_in_is_an_effect_with_its_own_parameters_and_settings() {
    with_host(|_| {
        let def = find_effect(GAIN).unwrap();
        assert_eq!(def.kind, EffectKind::Audio);
        assert_eq!(def.category, plugin::AUDIO_UNITS);
        let e = def.instance();
        assert_eq!(e.params["p0"].value, ParamValue::Float(0.5));
        let record = e.plugin.as_ref().unwrap();
        assert_eq!((record.maker.as_str(), record.state.bytes()), ("Test", GAIN.as_bytes()));
        assert!(!filmcraft_project::effect_defs().iter().any(|d| plugin::is_plugin(d.id)));
    });
    // without a plug-in system the same project still knows its name
    assert!(find_effect(GAIN).is_none());
}

#[test]
fn output_is_in_time_and_does_not_depend_on_how_it_is_requested() {
    with_host(|_| {
        let input = ramp(5000);
        for id in [GAIN, "au:aufx:late:test", "au:aufx:lat2:test"] {
            let whole = run(&effect(id), &input, input.len() + 2000, Mode::Offline);
            assert!(whole.iter().zip(&input).all(|(y, x)| (y - x * 0.5).abs() < 1e-6), "{id}");
            for cut in [1, 37, 64, 511, 512, 513, 1024] {
                assert_eq!(run(&effect(id), &input, cut, Mode::Playback), whole, "{id} in blocks of {cut}");
            }
        }
    });
}

#[test]
fn a_change_reaches_the_plug_in_at_its_sample() {
    with_host(|host| {
        let mut fx = create(&effect(GAIN), Tick::ZERO, 48_000, 1);
        let mut x = vec![1.0; 640];
        let (a, b) = x.split_at_mut(100);
        fx.process(&mut [a]);
        assert!(fx.set_param("p0", 2.0) && fx.set_param("p0", 3.0));
        assert!(!fx.set_param("nope", 1.0));
        fx.process(&mut [b]);
        let events = lock(&host.events).clone();
        assert_eq!(events, [(0, ParamEvent { offset: 100, param: 0, value: 3.0 })], "one event, with the last value");
        assert_eq!((x[512 + 99], x[512 + 100]), (0.5, 3.0));
    });
}

#[test]
fn a_crash_restarts_the_plug_in_once_and_then_bypasses_it() {
    with_host(|host| {
        let input = ramp(6000);
        let out = run(&effect("au:aufx:cras:test"), &input, 512, Mode::Offline);
        // it crashes in its fourth block, is started again, and crashes in the fourth block after that
        assert_eq!(host.opened.load(Ordering::SeqCst), 2);
        assert!(out[..6 * 512].iter().zip(&input).all(|(y, x)| (y - x * 0.5).abs() < 1e-6), "heard through the restart");
        assert_eq!(out[7 * 512..], input[7 * 512..], "then the sound passes unchanged and in time");
        let p = &problems()[0];
        assert!(p.bypassed() && p.offline && p.message().contains("crashed"), "{p:?}");
        // it stays bypassed until it gets a new chance
        assert_eq!(run(&effect("au:aufx:cras:test"), &input, 512, Mode::Offline), input);
        assert_eq!(host.opened.load(Ordering::SeqCst), 2);
        retry("au:aufx:cras:test");
        assert!(problems().is_empty());
        run(&effect("au:aufx:cras:test"), &input[..512], 512, Mode::Offline);
        assert_eq!(host.opened.load(Ordering::SeqCst), 3);
    });
}

#[test]
fn a_plug_in_taken_down_by_another_one_continues_without_a_mark() {
    with_host(|_| {
        let input = ramp(4000);
        let out = run(&effect("au:aufx:intr:test"), &input, 512, Mode::Offline);
        assert!(out.iter().zip(&input).all(|(y, x)| (y - x * 0.5).abs() < 1e-6));
        assert!(problems().is_empty());
    });
}

#[test]
fn bad_sound_never_reaches_the_mix() {
    with_host(|_| {
        let input = ramp(4000);
        let out = run(&effect("au:aufx:nan0:test"), &input, 512, Mode::Offline);
        assert!(out.iter().all(|x| x.is_finite()));
        assert_eq!(out[3 * 512..], input[3 * 512..]);
        assert_eq!(problems()[0].error, PluginError::NotFinite);
        assert!(!problems()[0].bypassed(), "the next chain tries again");
        // a bad sample that comes in is silence for the plug-in, not a failure
        let mut bad = input.clone();
        bad[700] = f32::INFINITY;
        bad[701] = f32::NAN;
        let out = run(&effect(GAIN), &bad, 512, Mode::Offline);
        assert_eq!((out[700], out[701]), (0.0, 0.0));
        assert!((out[702] - input[702] * 0.5).abs() < 1e-6);
    });
}

#[test]
fn a_plug_in_that_hangs_is_waited_for_once() {
    with_host(|_| {
        let input = ramp(48_000);
        let started = Instant::now();
        let out = run(&effect("au:aufx:hang:test"), &input, 512, Mode::Playback);
        assert_eq!(out, input);
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(problems()[0].message().contains("stopped responding"));
        assert_eq!(run(&effect("au:aufx:hang:test"), &input, 512, Mode::Offline), input);
    });
}

#[test]
fn scrubbing_does_not_wait_and_blames_nobody() {
    with_host(|_| {
        let mut r = Rig::new(&[noise, noise]);
        let plain = r.mix(5_000, 1_000);
        r.track(0).items[0].effects.push(effect("au:aufx:hang:test"));
        let live = LiveMix::new();
        let scrubbed = with_mode(Mode::Scrub, || r.mix_cut(5_000, 1_000, &[500], Some(&live)));
        assert_eq!(scrubbed, plain, "without the plug-in, in time");
        assert!(problems().is_empty(), "too little time to say anything about it: {:?}", problems());
        assert_eq!(mode(), Mode::Offline);
        r.mix_cut(5_000, 1_000, &[500], Some(&live));
        assert_eq!(problems()[0].error, PluginError::TimedOut);
    });
}

#[test]
fn a_slow_plug_in_is_bypassed_in_playback_and_used_by_exports() {
    with_host(|_| {
        let input = ramp(96_000);
        let slow = effect("au:aufx:slow:test");
        let out = run(&slow, &input, 1024, Mode::Playback);
        assert_eq!(out[95_000..], input[95_000..], "bypassed by the end");
        let p = &problems()[0];
        assert!(p.error == PluginError::TooSlow && p.message().contains("Exports still use it"), "{p:?}");
        let heard = run(&slow, &input[..2048], 512, Mode::Offline);
        assert!(heard.iter().zip(&input).all(|(y, x)| (y - x * 0.5).abs() < 1e-6));
        assert_eq!(run(&slow, &input[..2048], 512, Mode::Playback), input[..2048]);
    });
}

#[test]
fn a_missing_plug_in_passes_the_sound_and_is_reported_by_name() {
    with_host(|_| {
        let mut e = EffectInstance::bare("au:aufx:gone:test");
        e.params.insert("p9".into(), Param::new(ParamValue::Float(1.0)));
        e.plugin = Some(Box::new(PluginRecord { name: "Old Echo".into(), ..Default::default() }));
        let input = ramp(3000);
        assert_eq!(run(&e, &input, 512, Mode::Offline), input);
        let p = &problems()[0];
        assert_eq!((p.name.as_str(), &p.error), ("Old Echo", &PluginError::Missing));
        assert!(!p.bypassed());
    });
}

#[test]
fn a_dropout_does_not_start_the_plug_ins_over() {
    with_host(|host| {
        let mut r = Rig::new(&[noise, noise]);
        r.track(0).items[0].effects.push(effect("au:aufx:late:test"));
        r.track(1).effects.push(effect("au:aufx:lat2:test"));
        let whole = r.mix_cut(0, 20_000, &[1_024], None);
        let live = LiveMix::new();
        r.mix_cut(0, 4_096, &[1_024], Some(&live));
        let opened = host.opened.load(Ordering::SeqCst);
        // playback skips what it could not play in time
        for (from, n) in [(4_096 + 5_000, 2_048), (4_096 + 5_000 + 2_048 + 700, 1_024)] {
            let part = r.mix_cut(from, n, &[1_024], Some(&live));
            let at = from as usize;
            assert_eq!(part, [0, 1].map(|c| whole[c][at..at + n].to_vec()), "as if nothing had been skipped");
        }
        assert_eq!(host.opened.load(Ordering::SeqCst), opened, "the same plug-ins go on");
        // further ahead, or back, is a seek: everything starts fresh
        r.mix_cut(200_000, 1_024, &[1_024], Some(&live));
        assert_eq!(host.opened.load(Ordering::SeqCst), opened + 2);
        r.mix_cut(0, 1_024, &[1_024], Some(&live));
        assert_eq!(host.opened.load(Ordering::SeqCst), opened + 4);
    });
}

fn impulse(i: i64, _: usize) -> f32 {
    if i == 10_000 { 0.5 } else { 0.0 }
}

#[test]
fn clips_and_tracks_with_plug_ins_stay_in_time_with_the_rest() {
    with_host(|_| {
        // the impulse through a late plug-in on the clip and another on the track, next to a plain track
        let mut r = Rig::new(&[impulse, impulse]);
        let mut late = effect("au:aufx:late:test");
        late.params.get_mut("p0").unwrap().value = ParamValue::Float(1.0);
        r.track(0).items[0].effects.push(late.clone());
        r.track(0).effects.push(late.clone());
        for start in [9_000, 9_990, 10_000] {
            let [l, _] = r.mix(start, 1_500);
            let at = (10_000 - start) as usize;
            assert!((l[at] - 1.0).abs() < 1e-6, "both arrive together when the mix starts at {start}: {}", l[at]);
            assert!(l.iter().enumerate().all(|(i, x)| i == at || x.abs() < 1e-6));
        }
        // a plug-in that is not there leaves the clip where it is
        let at = late_index(&r);
        r.track(0).items[0].effects[at].effect = "au:aufx:gone:test".into();
        assert!((r.mix(9_000, 1_500)[0][1_000] - 1.0).abs() < 1e-6);
    });
}

fn late_index(r: &Rig) -> usize {
    let items = &r.p.sequence(r.seq).unwrap().audio_tracks[0].items;
    items[0].effects.iter().position(|e| plugin::is_plugin(&e.effect)).unwrap()
}

#[test]
fn playback_sounds_like_the_export_with_animated_plug_ins() {
    with_host(|_| {
        let mut r = Rig::new(&[noise, noise]);
        let mut e = effect("au:aufx:late:test");
        e.params.get_mut("p0").unwrap().keyframes = vec![kf(3_000, 0.0), kf(20_000, 2.0), kf(40_000, 0.5)];
        r.track(0).items[0].effects.push(e.clone());
        r.track(1).effects.push(e);
        let n = 48_000;
        let export = r.mix_cut(0, n, &[1601, 1602, 1601], None);
        let live = LiveMix::new();
        let playback = r.mix_cut(0, n, &[1024], Some(&live));
        assert_eq!(playback, export);
        assert_eq!(r.mix_cut(0, n, &[n], None), export);
        assert!(problems().is_empty());
    });
}
