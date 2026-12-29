//! The real Vision framework on pictures whose answer is known: a rendered phone or laptop
//! (`filmcraft_render::device3d`, which gives its exact coverage) over a drawn room.

use filmcraft_engine::smart_mask::segment::{Matte, Picture, Segmenter};
use filmcraft_project::{ParamValue, find_effect};
use filmcraft_render::{Image, device3d};
use filmcraft_time::Tick;

use super::requests::Vision;
use super::sample;

/// A rendered device: which one, its place in percent of the frame height, and its turn in degrees.
#[derive(Clone, Copy)]
struct Device {
    kind: u32,
    at: (f64, f64),
    yaw: f64,
    scale: f64,
}

fn screen() -> Image {
    let (w, h) = (270usize, 585usize);
    let mut img = Image::new(w, h);
    for y in 0..h {
        for x in 0..w {
            let card = (y / 97) % 2 == 0 && x > 24 && x < 246 && y % 97 > 12;
            let c = if card { [0.85, 0.45 + (y as f32) / 1800.0, 0.2] } else { [0.05, 0.12, 0.3] };
            img.px[(y * w + x) * 4..][..4].copy_from_slice(&[c[0], c[1], c[2], 1.0]);
        }
    }
    img
}

/// The device alone, premultiplied, on nothing.
fn device(d: Device, w: usize, h: usize) -> Image {
    let mut e = find_effect("device_scene").unwrap().instance();
    let mut set = |id: &str, v: ParamValue| e.param_mut(id).unwrap().value = v;
    set("device", ParamValue::Choice(d.kind));
    for (id, v) in [
        ("pos_x", d.at.0),
        ("pos_y", d.at.1),
        ("cam_yaw", d.yaw),
        ("scale", d.scale),
        ("contact_shadow", 0.0),
        ("floor_shadow", 0.0),
        ("floor_reflection", 0.0),
    ] {
        set(id, ParamValue::Float(v));
    }
    device3d::render(&screen(), &e, Tick::ZERO, &device3d::Frame::new(w, h))
}

/// A wall with a picture on it and a wooden table, in linear light.
fn room(x: usize, y: usize, w: usize, h: usize) -> [f32; 3] {
    let (u, v) = (x as f32 / w as f32, y as f32 / h as f32);
    if v < 0.72 {
        let shade = 0.55 - 0.18 * (u - 0.3).abs() - 0.1 * v;
        [shade * 0.95, shade * 0.93, shade * 0.86]
    } else {
        let grain = ((v * 240.0 + (u * 14.0).sin() * 3.0).sin() * 0.5 + 0.5) * 0.05;
        [0.26 + grain, 0.15 + grain * 0.7, 0.08 + grain * 0.4]
    }
}

/// `objects` over the room as an RGBA picture, and the exact coverage of each.
fn scene(objects: &[Device], w: usize, h: usize) -> (Vec<u8>, Vec<Vec<f32>>) {
    let drawn: Vec<Image> = objects.iter().map(|d| device(*d, w, h)).collect();
    let mut rgba = Vec::with_capacity(w * h * 4);
    for i in 0..w * h {
        let mut c = room(i % w, i / w, w, h);
        for img in &drawn {
            let p = &img.px[i * 4..i * 4 + 4];
            c = std::array::from_fn(|k| p[k] + c[k] * (1.0 - p[3]));
        }
        rgba.extend(c.map(|v| (v.clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0 + 0.5) as u8));
        rgba.push(255);
    }
    (rgba, drawn.iter().map(|img| img.px.chunks(4).map(|p| p[3]).collect()).collect())
}

/// Intersection over union of a matte and the true coverage.
fn overlap(m: &Matte, truth: &[f32]) -> f64 {
    let (mut both, mut any) = (0.0f64, 0.0f64);
    for (&p, &t) in m.px.iter().zip(truth) {
        let p = f64::from(p) / 255.0;
        both += p.min(f64::from(t));
        any += p.max(f64::from(t));
    }
    both / any.max(1e-9)
}

#[test]
fn a_drawn_object_is_found_where_it_is() {
    let (w, h, rgba) = sample::picture();
    let found = Vision.objects(Picture { w, h, rgba: &rgba }).unwrap();
    let n = found.map().at(126.0 / 256.0, 138.0 / 256.0);
    assert_ne!(n, 0, "the ball is an object");
    assert_eq!(found.map().at(0.05, 0.05), 0, "the wall is not");
    let matte = found.matte(&[n]).unwrap();
    assert_eq!((matte.w, matte.h), (w, h));
    let truth: Vec<f32> = (0..w * h).map(|i| f32::from(((i % w) as f32 - 126.0).hypot((i / w) as f32 - 138.0) < 58.0)).collect();
    let iou = overlap(&matte, &truth);
    eprintln!("MEASURE ball {iou:.4}");
    assert!(iou > 0.9, "{iou}");
    assert!(found.matte(&[200]).is_err(), "a number that is not there is refused, not guessed");
}

#[test]
fn rendered_devices_are_cut_out_closely() {
    let (w, h) = (1920usize, 1080usize);
    for (name, d) in [
        ("phone", Device { kind: 0, at: (0.0, 0.0), yaw: 24.0, scale: 100.0 }),
        ("phone left", Device { kind: 0, at: (-45.0, 5.0), yaw: -30.0, scale: 80.0 }),
        ("laptop", Device { kind: 1, at: (10.0, 0.0), yaw: 30.0, scale: 80.0 }),
    ] {
        let (rgba, truth) = scene(&[d], w, h);
        let t0 = std::time::Instant::now();
        let found = Vision.objects(Picture { w, h, rgba: &rgba }).unwrap();
        let t1 = std::time::Instant::now();
        let map = found.map();
        let mut counts = [0usize; 256];
        map.label.iter().for_each(|&l| counts[l as usize] += 1);
        let best = (1..=255u8).max_by_key(|&l| counts[l as usize]).filter(|&l| counts[l as usize] > 0);
        eprintln!("MEASURE {name}: map {}x{} counts {:?}", map.w, map.h, &counts[..5]);
        let matte = found.matte(&[best.expect("something is found")]).unwrap();
        let iou = overlap(&matte, &truth[0]);
        eprintln!("MEASURE {name}: iou {iou:.4}, request {:?}, matte {:?}", t1 - t0, t1.elapsed());
        assert!(iou > 0.9, "{name}: {iou}");
    }
}

/// No picture of a person is used here, so this only shows that the request runs, that it answers
/// with a matte, and that it does not take a phone for a person.
#[test]
fn the_people_request_runs_and_finds_nobody_in_an_empty_room() {
    let (w, h) = (1280usize, 720usize);
    let (rgba, _) = scene(&[Device { kind: 0, at: (0.0, 0.0), yaw: 24.0, scale: 90.0 }], w, h);
    let matte = Vision.people(Picture { w, h, rgba: &rgba }).unwrap();
    eprintln!("MEASURE people matte {}x{}", matte.w, matte.h);
    let covered = matte.px.iter().filter(|&&p| p > 127).count() as f64 / matte.px.len() as f64;
    assert!(covered < 0.01, "{covered}");
}

#[test]
fn the_support_check_passes_on_this_mac() {
    let s = Vision.check();
    assert_eq!((s.objects, s.people), (Ok(()), Ok(())));
}

#[test]
fn a_damaged_picture_is_an_error() {
    assert!(Vision.objects(Picture { w: 10, h: 10, rgba: &[0; 12] }).is_err());
    assert!(Vision.people(Picture { w: 0, h: 0, rgba: &[] }).is_err());
}
