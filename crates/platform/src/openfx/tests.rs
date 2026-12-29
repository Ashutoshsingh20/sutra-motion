//! Real OpenFX plug-ins on real pictures: samples of the OpenFX project, and one that misbehaves on
//! request.
//!
//! They are built outside the repository by `tests/plug-ins/build.sh`, and found through
//! `OFX_PLUGIN_PATH`. Without them these tests say that they were skipped and check nothing.

use std::path::PathBuf;
use std::sync::{Arc, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use filmcraft_geom::Vec2;
use filmcraft_project::effect::plugin;
use filmcraft_project::{EffectInstance, EffectKind, Keyframe, ParamKind, ParamValue, find_effect};
use filmcraft_render::image::Image;
use filmcraft_render::video_plugins::{self, Job, PluginError, VideoPluginHost};
use filmcraft_time::Tick;

use super::{OpenFx, PATH_VARIABLE};
use crate::plugin_process::tests::{ONE, use_test_program};

const BENCH: &str = "in.sutrify.test.Bench";
const CRASH: u32 = 1;
const HANG: u32 = 2;
const FAIL: u32 = 3;
const NAN: u32 = 4;
const PREVIOUS: u32 = 5;

fn folder() -> Option<PathBuf> {
    let dir = std::env::var_os(PATH_VARIABLE).map(PathBuf::from).filter(|d| d.join("Bench.ofx.bundle").is_dir());
    if dir.is_none() {
        println!("SKIPPED: build the plug-ins with tests/plug-ins/build.sh and set {PATH_VARIABLE}");
    }
    dir
}

/// The plug-ins as those of the program, to one test at a time.
fn alone() -> Option<(MutexGuard<'static, ()>, Arc<OpenFx>)> {
    let g = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    let dir = folder()?;
    use_test_program();
    let host = Arc::new(OpenFx::new(vec![dir], None));
    video_plugins::set_host(Some(host.clone()));
    host.rescan();
    Some((g, host))
}

fn bench() -> String {
    plugin::video_effect_id(BENCH, 1)
}

fn effect(id: &str, params: &[(&str, ParamValue)]) -> EffectInstance {
    let mut e = find_effect(id).unwrap_or_else(|| panic!("{id}: {:?}", video_plugins::unopened(id))).instance();
    for (p, v) in params {
        e.params.get_mut(*p).unwrap_or_else(|| panic!("no {p}")).value = v.clone();
    }
    e
}

/// A picture in which every pixel is another one.
fn picture(w: usize, h: usize, light: f32) -> Image {
    let mut img = Image::new(w, h);
    for (i, p) in img.px.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (x, y) = ((i % w) as f32 / w as f32, (i / w) as f32 / h as f32);
        *p = [x * light, y * light, 0.25 * light, 1.0];
    }
    img
}

struct Shot<'a> {
    effect: &'a EffectInstance,
    input: &'a Image,
    seconds: f64,
    scale: f64,
}

/// The picture the plug-in makes, 25 frames a second into a clip of four seconds. The clip has the
/// light of its time: frame `n` is `n / 100` as bright as `picture(.., 1.0)`.
fn shoot(host: &OpenFx, s: &Shot) -> Result<Option<Image>, PluginError> {
    let (w, h) = (s.input.w, s.input.h);
    let frame = |dt: f64| Some(picture(w, h, ((s.seconds + dt) * 25.0) as f32 / 100.0));
    let t = Tick::from_seconds_f64(s.seconds);
    host.render(&Job { effect: s.effect, t, input: s.input, scale: s.scale, seconds: s.seconds, length: 4.0, frame_rate: 25.0, frame: &frame, offline: true })
}

/// The largest difference between two pictures.
fn off(a: &Image, b: &Image) -> f32 {
    assert_eq!((a.w, a.h), (b.w, b.h));
    a.px.iter().zip(&b.px).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max)
}

/// `img` with every display-referred value put through `f`.
fn display(img: &Image, f: impl Fn(f32) -> f32) -> Image {
    let mut out = img.clone();
    for p in out.px.as_chunks_mut::<4>().0 {
        for c in &mut p[..3] {
            *c = filmcraft_color::srgb_to_linear(f(filmcraft_color::linear_to_srgb(*c)));
        }
    }
    out
}

#[test]
fn filters_are_listed_by_their_own_groups_and_the_others_are_named() {
    let Some((_g, host)) = alone() else { return };
    let list = host.list();
    let b = list.iter().find(|i| i.id == bench()).unwrap_or_else(|| panic!("{list:?}"));
    assert_eq!((b.name.as_str(), b.version.as_str(), b.group.as_str()), ("Test Bench", "1.2", "Sutra Motion/Tests"));
    assert!(list.iter().any(|i| i.id.contains("invert")) && list.len() >= 3, "{list:?}");
    let said = format!("{:?}", host.unreadable());
    assert!(said.contains("CrossFade") && !said.contains("Bench"), "a transition is no filter: {said}");
    let def = find_effect(&bench()).unwrap();
    assert_eq!((def.kind, def.category), (EffectKind::Video, &["Video Effects", "Sutra Motion / Tests"][..]));
}

#[test]
fn parameters_have_their_names_ranges_groups_and_defaults() {
    let Some((_g, host)) = alone() else { return };
    let def = find_effect(&bench()).unwrap();
    let p = |id: &str| def.params.iter().find(|p| p.id == id).unwrap_or_else(|| panic!("no {id} in {:?}", def.params.iter().map(|p| p.id).collect::<Vec<_>>()));
    assert!(
        matches!(p("gain").kind, ParamKind::Float { min: 0.0, max: 4.0, soft_max: 2.0, .. })
            && p("gain").default == ParamValue::Float(1.0)
            && p("gain").animatable
    );
    assert!(matches!(p("spot").kind, ParamKind::Point) && matches!(p("tint").kind, ParamKind::Color) && matches!(p("ahead").kind, ParamKind::Bool));
    assert!(matches!(p("size").kind, ParamKind::Float { min: 0.0, max: 500.0, decimals: 0, .. }));
    assert_eq!((p("note").default.clone(), p("action").group), (ParamValue::Text("as it was".into()), Some("Trouble")));
    assert!(matches!(p("action").kind, ParamKind::Choice(names) if names.len() == 6 && names[5] == "Previous Frame"));
    assert_eq!(host.describe(&bench()).unwrap().left_out, ["Press Me"]);
    for i in host.list() {
        let d = host.describe(&i.id).unwrap_or_else(|e| panic!("{} {e}", i.name));
        println!("{:<14} {:<22} {:>2} parameters, left out {:?}", i.name, i.group, d.params.len(), d.left_out);
    }
}

#[test]
fn a_gain_and_a_tint_change_every_pixel_by_exactly_that() {
    let Some((_g, host)) = alone() else { return };
    let img = picture(64, 36, 0.8);
    let still = shoot(&host, &Shot { effect: &effect(&bench(), &[]), input: &img, seconds: 1.0, scale: 1.0 }).unwrap().unwrap();
    assert!(off(&still, &img) < 1e-5, "{}", off(&still, &img));
    let e = effect(&bench(), &[("gain", ParamValue::Float(0.5)), ("tint", ParamValue::Color([1.0, 0.5, 1.0, 1.0]))]);
    let out = shoot(&host, &Shot { effect: &e, input: &img, seconds: 1.0, scale: 1.0 }).unwrap().unwrap();
    let mut want = display(&img, |v| v * 0.5);
    let green = display(&img, |v| v * 0.25);
    want.px.as_chunks_mut::<4>().0.iter_mut().zip(green.px.as_chunks::<4>().0).for_each(|(w, g)| w[1] = g[1]);
    assert!(off(&out, &want) < 1e-5, "{}", off(&out, &want));
}

/// The samples of the OpenFX project go through its own support library.
#[test]
fn the_projects_own_invert_inverts() {
    let Some((_g, host)) = alone() else { return };
    let id = host.list().into_iter().find(|i| i.id.contains("invert")).unwrap().id;
    let img = picture(320, 180, 1.0);
    let out = shoot(&host, &Shot { effect: &effect(&id, &[]), input: &img, seconds: 0.0, scale: 1.0 }).unwrap().unwrap();
    let mut want = display(&img, |v| 1.0 - v);
    // this sample inverts the transparency too when its box for that is ticked; what it is given is opaque
    let clear = out.px[3] == 0.0;
    println!("alpha is inverted too: {clear}");
    if clear {
        assert!(out.px.iter().all(|v| *v == 0.0));
        return;
    }
    want.px.iter_mut().skip(3).step_by(4).for_each(|a| *a = 1.0);
    assert!(off(&out, &want) < 1e-5, "{}", off(&out, &want));
}

#[test]
fn a_point_is_where_it_was_put_at_every_size_of_the_preview() {
    let Some((_g, host)) = alone() else { return };
    // 40 and 30 full-resolution pixels from the top left corner of a clip of 200 by 100
    let e = effect(&bench(), &[("size", ParamValue::Float(4.0)), ("spot", ParamValue::Vec2(Vec2::new(40.0, 30.0)))]);
    for scale in [1.0, 0.5] {
        let img = picture((200.0 * scale) as usize, (100.0 * scale) as usize, 0.1);
        let out = shoot(&host, &Shot { effect: &e, input: &img, seconds: 1.0, scale }).unwrap().unwrap();
        let lit: Vec<(f64, f64)> =
            (0..img.w * img.h).filter(|i| out.px[i * 4 + 2] > 0.9).map(|i| (((i % img.w) as f64 + 0.5) / scale, ((i / img.w) as f64 + 0.5) / scale)).collect();
        assert!(!lit.is_empty(), "no spot at scale {scale}");
        let middle = lit.iter().fold((0.0, 0.0), |s, p| (s.0 + p.0 / lit.len() as f64, s.1 + p.1 / lit.len() as f64));
        assert!((middle.0 - 40.0).abs() < 1.01 && (middle.1 - 30.0).abs() < 1.01, "scale {scale}: {middle:?}");
    }
}

#[test]
fn keyframes_count_at_the_time_the_plug_in_asks_for() {
    let Some((_g, host)) = alone() else { return };
    let img = picture(32, 18, 0.5);
    let mut e = effect(&bench(), &[]);
    let key = |frame: f64, v: f64| Keyframe::new(Tick::from_seconds_f64(frame / 25.0), ParamValue::Float(v));
    e.params.get_mut("gain").unwrap().keyframes = vec![key(0.0, 0.0), key(50.0, 1.0)];
    for (ahead, gain) in [(false, 0.5), (true, 0.52)] {
        e.params.get_mut("ahead").unwrap().value = ParamValue::Bool(ahead);
        let out = shoot(&host, &Shot { effect: &e, input: &img, seconds: 1.0, scale: 1.0 }).unwrap().unwrap();
        let want = display(&img, |v| v * gain);
        assert!(off(&out, &want) < 1e-4, "ahead: {ahead}, off by {}", off(&out, &want));
    }
}

#[test]
fn a_plug_in_gets_the_other_frames_it_asks_for() {
    let Some((_g, host)) = alone() else { return };
    let e = effect(&bench(), &[("action", ParamValue::Choice(PREVIOUS))]);
    // frame 50 of the clip, for which it asks for frame 49
    let img = picture(32, 18, 0.5);
    let out = shoot(&host, &Shot { effect: &e, input: &img, seconds: 2.0, scale: 1.0 }).unwrap().unwrap();
    assert!(off(&out, &picture(32, 18, 0.49)) < 1e-4, "{}", off(&out, &picture(32, 18, 0.49)));
    // the first frame has none before it: the clip stands still there
    let img = picture(32, 18, 0.0);
    let out = shoot(&host, &Shot { effect: &e, input: &img, seconds: 0.0, scale: 1.0 }).unwrap().unwrap();
    assert!(off(&out, &img) < 1e-4);
}

#[test]
fn a_crash_a_hang_and_nonsense_are_errors_and_the_next_picture_is_right() {
    let Some((_g, host)) = alone() else { return };
    let img = picture(64, 36, 0.5);
    let shot = |action: u32, offline: bool| {
        let e = effect(&bench(), &[("action", ParamValue::Choice(action))]);
        let job = Job { effect: &e, t: Tick(0), input: &img, scale: 1.0, seconds: 0.0, length: 4.0, frame_rate: 25.0, frame: &|_| None, offline };
        host.render(&job)
    };
    assert_eq!(shot(CRASH, true).unwrap_err(), PluginError::Crashed);
    assert!(matches!(shot(FAIL, true), Err(PluginError::Failed(_))));
    assert!(shot(NAN, true).unwrap().unwrap().px[0].is_nan(), "it is for the renderer to refuse it");
    let started = Instant::now();
    assert_eq!(shot(HANG, false).unwrap_err(), PluginError::TimedOut);
    assert!(started.elapsed() < Duration::from_secs(30));
    assert!(off(&shot(0, true).unwrap().unwrap(), &img) < 1e-5);
}

/// What a 1080p picture costs, against the plug-in's own work, which is one pass over the pixels.
#[test]
fn the_cost_of_a_full_hd_picture() {
    let Some((_g, host)) = alone() else { return };
    let img = picture(1920, 1080, 0.5);
    for name in ["Bench", "invert"] {
        let id = host.list().into_iter().find(|i| i.id.contains(name)).unwrap().id;
        let e = effect(&id, &[]);
        let one = |n: u32| {
            let started = Instant::now();
            (0..n).for_each(|i| drop(shoot(&host, &Shot { effect: &e, input: &img, seconds: f64::from(i) / 25.0, scale: 1.0 }).unwrap()));
            started.elapsed() / n
        };
        let first = one(1);
        println!("{name}: first picture {first:?}, then {:?} each", one(20));
    }
}
