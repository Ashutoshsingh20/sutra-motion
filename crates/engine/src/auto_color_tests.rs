//! Automatic Color on pictures whose fault is known: the picture as it should be, and the same
//! picture with a cast, two stops too dark, or squeezed into part of the range.

use std::sync::Arc;

use filmcraft_color::{linear_to_srgb, srgb_to_linear};
use filmcraft_project::{ClipId, ParamValue};
use filmcraft_render::color_match::oklab;
use serde_json::{Value, json};

use crate::Session;
use crate::media_test_util::tmp_dir;

const W: usize = 320;
const H: usize = 180;

type Rgb = [f32; 3];

/// A well-exposed neutral picture: sky, grass, a wall with a grey card and colour patches.
/// sRGB-encoded.
fn good(x: usize, y: usize) -> Rgb {
    let (u, v) = (x as f32 / W as f32, y as f32 / H as f32);
    if v < 0.3 {
        let k = v / 0.3;
        return [0.42 + 0.3 * k, 0.6 + 0.2 * k, 0.86 + 0.06 * k];
    }
    if v > 0.82 {
        let k = 0.75 + 0.5 * ((x * 7 + y * 13) % 17) as f32 / 17.0;
        return [0.28 * k, 0.42 * k, 0.18 * k];
    }
    // twelve patches: a grey scale above, colours below
    let n = ((u * 6.0) as usize).min(5);
    if (v - 0.3) / 0.52 < 0.5 {
        return [[0.05; 3], [0.2; 3], [0.36; 3], [0.52; 3], [0.72; 3], [0.94; 3]][n];
    }
    [[0.76, 0.58, 0.5], [0.45, 0.31, 0.26], [0.7, 0.2, 0.2], [0.25, 0.35, 0.65], [0.9, 0.75, 0.25], [0.5, 0.5, 0.5]][n]
}

fn is_grey(x: usize, y: usize) -> bool {
    let c = good(x, y);
    c[0] == c[1] && c[1] == c[2]
}

fn linear(c: Rgb, f: impl Fn(Rgb) -> Rgb) -> Rgb {
    f(c.map(srgb_to_linear)).map(linear_to_srgb)
}

/// A session with one clip per picture on V1, the first selected. Every picture is a still.
fn session(name: &str, w: usize, h: usize, pictures: &[&dyn Fn(usize, usize) -> Rgb]) -> (Session, Vec<ClipId>) {
    let dir = tmp_dir(name);
    let mut paths = Vec::new();
    for (n, f) in pictures.iter().enumerate() {
        let mut px = Vec::with_capacity(w * h * 4);
        for y in 0..h {
            for x in 0..w {
                px.extend(f(x, y).map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8));
                px.push(255);
            }
        }
        let path = dir.join(format!("p{n}.png"));
        std::fs::write(&path, filmcraft_export::encode_png(px, w as u32, h as u32).unwrap()).unwrap();
        paths.push(path.to_string_lossy().into_owned());
    }
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"name": "S", "width": w, "height": h, "fps": 24})).unwrap();
    let r = s.execute("file.import", json!({"paths": paths})).unwrap();
    let mut clips = Vec::new();
    for (n, it) in r["items"].as_array().unwrap().iter().enumerate() {
        s.execute("timeline.place", json!({"item": it, "track": "V1", "seconds": n * 5})).unwrap();
    }
    let q = s.active_sequence().unwrap();
    clips.extend(q.video_tracks[0].items.iter().map(|i| i.id));
    assert_eq!(clips.len(), pictures.len());
    s.state.selection = vec![clips[0]];
    (s, clips)
}

/// The program at a clip's start, as sRGB bytes.
fn shot(s: &Session, clip: ClipId) -> Vec<[u8; 3]> {
    let t = s.active_sequence().unwrap().find_item(clip).unwrap().1.start;
    let img = s.render_program_at(1.0, t).unwrap();
    img.over_black_rgba8().as_chunks::<4>().0.iter().map(|p| [p[0], p[1], p[2]]).collect()
}

fn lab(c: [u8; 3]) -> Rgb {
    oklab(c.map(|v| srgb_to_linear(v as f32 / 255.0)))
}

/// Mean distance (Oklab) from the picture as it should be, and the mean colour of its greys.
fn error(got: &[[u8; 3]]) -> (f32, f32) {
    let (mut d, mut g, mut n) = (0.0, 0.0, 0.0);
    for y in 0..H {
        for x in 0..W {
            let a = lab(got[y * W + x]);
            let b = oklab(good(x, y).map(srgb_to_linear));
            d += ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt();
            if is_grey(x, y) {
                g += (a[1] * a[1] + a[2] * a[2]).sqrt();
                n += 1.0;
            }
        }
    }
    (d / (W * H) as f32, g / n)
}

/// Pixels at the ends of the range: (white, black).
fn ends(px: &[[u8; 3]]) -> (usize, usize) {
    (px.iter().filter(|p| p.contains(&255)).count(), px.iter().filter(|p| p.contains(&0)).count())
}

fn value(r: &Value, clip: usize, k: &str) -> f64 {
    r["clips"][clip]["values"][k].as_f64().unwrap_or_else(|| panic!("{k} in {r}"))
}

#[test]
fn known_faults_get_smaller_and_nothing_new_clips() {
    let warm = |x, y| linear(good(x, y), |c| [c[0], c[1] * 0.8, c[2] * 0.56]);
    let cool = |x, y| linear(good(x, y), |c| [c[0] * 0.62, c[1] * 0.84, c[2]]);
    let green = |x, y| linear(good(x, y), |c| [c[0] * 0.82, c[1], c[2] * 0.82]);
    let dark = |x, y| linear(good(x, y), |c| c.map(|v| v * 0.25));
    let hazy = |x, y| good(x, y).map(|v| 0.22 + 0.5 * v);
    // a third of the range: Whites, Blacks and Contrast together reach only part of the way
    let flat = |x, y| good(x, y).map(|v| 0.3 + 0.35 * v);
    let bright = |x, y| linear(good(x, y), |c| c.map(|v| 0.05 + v * 1.7));
    let dark_warm = |x, y| linear(good(x, y), |c| [c[0] * 0.3, c[1] * 0.25, c[2] * 0.17]);
    // (fault, picture, the error left at most, the cast left at most)
    type Case<'a> = (&'a str, &'a dyn Fn(usize, usize) -> Rgb, f32, Option<f32>);
    let cases: [Case; 8] = [
        ("warm", &warm, 0.5, Some(0.35)),
        ("cool", &cool, 0.5, Some(0.35)),
        ("green", &green, 0.5, Some(0.35)),
        ("dark", &dark, 0.5, None),
        ("low contrast", &hazy, 0.6, None),
        ("very flat", &flat, 0.65, None),
        ("too bright", &bright, 0.8, None),
        ("dark and warm", &dark_warm, 0.5, Some(0.4)),
    ];
    let (mut s, clips) = session("auto-faults", W, H, &cases.map(|c| c.1));
    for (n, (name, _, most, cast)) in cases.iter().enumerate() {
        let before = shot(&s, clips[n]);
        let r = s.execute("lumetri.auto", json!({"clip": clips[n].0})).unwrap();
        let after = shot(&s, clips[n]);
        let (e0, e1) = (error(&before), error(&after));
        eprintln!(
            "{name:>14}: error {:.4} -> {:.4}, cast {:.4} -> {:.4}, ends {:?} -> {:?}\n                {}",
            e0.0,
            e1.0,
            e0.1,
            e1.1,
            ends(&before),
            ends(&after),
            r["clips"][0]["values"]
        );
        assert!(e1.0 < e0.0 * most, "{name}: {e0:?} -> {e1:?}");
        if let Some(most) = cast {
            assert!(e1.1 < e0.1 * most, "{name}: {e0:?} -> {e1:?}");
        }
        let (c0, c1) = (ends(&before), ends(&after));
        assert!(c1.0 <= c0.0 && c1.1 <= c0.1, "{name}: clipping {c0:?} -> {c1:?}");
    }
}

#[test]
fn a_good_picture_is_left_nearly_alone() {
    let night = |x: usize, y: usize| if y < 40 && x % 60 < 6 { [0.95, 0.93, 0.9] } else { good(x, y).map(|v| 0.02 + v * 0.18) };
    let (mut s, clips) = session("auto-good", W, H, &[&good, &night]);
    let before = shot(&s, clips[0]);
    let r = s.execute("lumetri.auto", json!({"clip": clips[0].0})).unwrap();
    let after = shot(&s, clips[0]);
    let most = before.iter().zip(&after).flat_map(|(a, b)| (0..3).map(|k| a[k].abs_diff(b[k]))).max().unwrap();
    eprintln!("good: at most {most}/255 apart, {}", r["clips"][0]["values"]);
    assert!(error(&after).0 < 0.012, "{:?}", error(&after));
    // a night scene with lamps has no room for exposure: it stays a night scene
    let r = s.execute("lumetri.auto", json!({"clip": clips[1].0})).unwrap();
    let px = shot(&s, clips[1]);
    let mean = px.iter().map(|p| lab(*p)[0]).sum::<f32>() / px.len() as f32;
    eprintln!("night: lightness {mean:.3}, {}", r["clips"][0]["values"]);
    assert!(mean < 0.45, "{mean}");
}

#[test]
fn a_sunset_keeps_its_colour() {
    // orange at the horizon, violet above, a sun, dark hills
    let sunset = |x: usize, y: usize| {
        let (u, v) = (x as f32 / W as f32, y as f32 / H as f32);
        let hill = 0.72 + 0.06 * (u * 9.0).sin();
        if v > hill {
            return [0.1 + 0.03 * u, 0.06, 0.07];
        }
        let k = v / hill;
        let sun = (-((u - 0.6).powi(2) * 3.0 + (v - 0.6).powi(2)) * 90.0).exp();
        [0.38 + 0.55 * k + 0.05 * sun, 0.24 + 0.32 * k + 0.35 * sun, 0.42 - 0.2 * k + 0.3 * sun]
    };
    let (mut s, clips) = session("auto-sunset", W, H, &[&sunset]);
    let colour = |px: &[[u8; 3]]| {
        let (mut c, mut warm) = (0.0, 0.0);
        for p in px {
            let o = lab(*p);
            c += (o[1] * o[1] + o[2] * o[2]).sqrt();
            warm += o[2] + o[1];
        }
        (c / px.len() as f32, warm / px.len() as f32)
    };
    let before = colour(&shot(&s, clips[0]));
    let r = s.execute("lumetri.auto", json!({})).unwrap();
    let after = colour(&shot(&s, clips[0]));
    eprintln!("sunset: chroma {:.3} -> {:.3}, warmth {:.3} -> {:.3}, {}", before.0, after.0, before.1, after.1, r["clips"][0]);
    assert!(after.0 > before.0 * 0.85 && after.1 > before.1 * 0.8, "{before:?} -> {after:?}");
}

#[test]
fn black_bars_and_empty_frames_do_not_count() {
    let dark = |x: usize, y: usize| linear(good(x, y), |c| [c[0] * 0.3, c[1] * 0.25, c[2] * 0.17]);
    // the same picture between bars that fill 40 % of the frame
    let boxed = |x: usize, y: usize| if (60..60 + H).contains(&y) { dark(x, y - 60) } else { [0.0; 3] };
    let plain = |x: usize, y: usize| if (60..60 + H).contains(&y) { dark(x, y - 60) } else { dark(x, (y * 7) % H) };
    let (mut s, clips) = session("auto-bars", W, 300, &[&boxed, &plain]);
    let a = s.execute("lumetri.auto", json!({"clip": clips[0].0})).unwrap();
    let b = s.execute("lumetri.auto", json!({"clip": clips[1].0})).unwrap();
    eprintln!("boxed {}\nplain {}", a["clips"][0]["values"], b["clips"][0]["values"]);
    for (k, near) in [("temperature", 8.0), ("tint", 6.0), ("exposure", 0.25)] {
        assert!((value(&a, 0, k) - value(&b, 0, k)).abs() < near, "{k}: {a} vs {b}");
    }

    let (mut s, clips) = session("auto-empty", W, H, &[&|_, _| [0.0; 3], &|_, _| [0.7, 0.3, 0.2], &dark]);
    let steps = s.history.undo.len();
    for c in &clips[..2] {
        let e = s.execute("lumetri.auto", json!({"clip": c.0})).unwrap_err().to_string();
        assert!(e.contains("single colour"), "{e}");
    }
    assert_eq!(s.history.undo.len(), steps, "a clip that cannot be judged gets no undo step");
    // with a good clip among them, that one is corrected and the others are named
    let r = s.execute("lumetri.auto", json!({"clips": clips.iter().map(|c| c.0).collect::<Vec<_>>(), "wait": true})).unwrap();
    assert_eq!(r["changed"], 1, "{r}");
    assert!(r["clips"][0]["skipped"].is_string() && r["clips"][2]["changed"] == true, "{r}");
}

#[test]
fn auto_is_one_undo_step_with_an_amount_and_repeats_itself() {
    let dark = |x: usize, y: usize| linear(good(x, y), |c| [c[0] * 0.3, c[1] * 0.25, c[2] * 0.17]);
    let (mut s, clips) = session("auto-undo", W, H, &[&dark]);
    let original = s.project.clone();
    let full = s.execute("lumetri.auto", json!({})).unwrap();
    assert_eq!(full["changed"], 1);
    // it reads the picture as it was before Color Grading, so running it again changes nothing
    let graded = s.project.clone();
    let again = s.execute("lumetri.auto", json!({})).unwrap();
    assert_eq!((again["changed"].as_u64(), &again["clips"][0]["values"]), (Some(0), &full["clips"][0]["values"]));
    assert!(Arc::ptr_eq(&graded, &s.project), "no second undo step");
    assert_eq!(s.undo().as_deref(), Some("Automatic Color"));
    assert_eq!(*s.project, *original, "Color Grading and its sliders went in as one step");
    s.redo();
    assert_eq!(*s.project, *graded);
    // the amount scales it, and 0 puts the sliders back to neutral
    let half = s.execute("lumetri.auto", json!({"amount": 50})).unwrap();
    for k in ["temperature", "exposure"] {
        let (f, h) = (value(&full, 0, k), value(&half, 0, k));
        assert!((h - f / 2.0).abs() < 0.06 + f.abs() * 0.05, "{k}: {f} and {h}");
    }
    s.execute("lumetri.auto", json!({"amount": 0})).unwrap();
    let e = s.active_sequence().unwrap().find_item(clips[0]).unwrap().1.effects.iter().find(|e| e.effect == "lumetri").unwrap().clone();
    assert_eq!(e.param("exposure").unwrap().value, ParamValue::Float(0.0));
    assert!(s.execute("lumetri.auto", json!({"amount": 140})).is_err());
    // nothing selected: the command says what it needs
    s.state.selection.clear();
    assert!(!s.is_enabled("lumetri.auto"));
}

#[test]
fn other_grading_and_later_effects_are_kept_and_not_counted() {
    let dark = |x: usize, y: usize| linear(good(x, y), |c| c.map(|v| v * 0.25));
    let (mut s, clips) = session("auto-kept", W, H, &[&dark]);
    let plain = s.execute("lumetri.auto", json!({})).unwrap();
    let idx = s.active_sequence().unwrap().find_item(clips[0]).unwrap().1.effects.iter().position(|e| e.effect == "lumetri").unwrap();
    // a creative look and an effect after Color Grading that would mislead the analysis
    s.execute("effects.setParam", json!({"clip": clips[0].0, "effect": idx, "param": "creative_sat", "value": 0.0})).unwrap();
    s.execute("effects.apply", json!({"effect": "invert"})).unwrap();
    let r = s.execute("lumetri.auto", json!({})).unwrap();
    assert_eq!(r["clips"][0]["values"], plain["clips"][0]["values"]);
    let it = s.active_sequence().unwrap().find_item(clips[0]).unwrap().1.clone();
    assert_eq!(it.effects[idx].param("creative_sat").unwrap().value, ParamValue::Float(0.0));
    assert!(it.effects.iter().any(|e| e.effect == "invert"));
}

#[test]
fn several_clips_run_in_a_job_that_can_be_cancelled() {
    let dark = |x: usize, y: usize| linear(good(x, y), |c| c.map(|v| v * 0.25));
    let (mut s, clips) = session("auto-job", W, H, &[&dark, &dark]);
    s.state.selection = clips.clone();
    let before = s.project.clone();
    let finish = |s: &mut Session, cancel: bool| {
        let id = s.execute("lumetri.auto", json!({})).unwrap()["job"].as_u64().unwrap();
        assert!(s.execute("lumetri.auto", json!({})).is_err(), "one at a time on a sequence");
        let job = s.jobs.iter().find(|j| j.id == id).unwrap().clone();
        if cancel {
            job.progress.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        while job.result.lock().unwrap().is_none() || !job.progress.finished.load(std::sync::atomic::Ordering::Relaxed) {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        s.poll_persistence();
    };
    finish(&mut s, true);
    assert!(Arc::ptr_eq(&before, &s.project), "a cancelled run changes nothing");
    finish(&mut s, false);
    assert_ne!(*before, *s.project);
    assert_eq!(s.undo().as_deref(), Some("Automatic Color"));
    assert_eq!(*before, *s.project, "both clips in one undo step");
}
