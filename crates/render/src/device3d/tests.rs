//! Tests of the whole scene: geometry against the camera, the picture's shape and orientation,
//! keyframes, render scale, hostile parameters, and the sample renders used to look at it.

use std::time::Instant;

use filmcraft_project::effect::device::DEVICE_SCENE;
use filmcraft_project::{Param, ParamKind, ParamValue, find_effect};
use filmcraft_time::Tick;

use super::*;
use crate::vfx::{TextLook, draw_text};

fn inst(set: &[(&str, f64)]) -> EffectInstance {
    let mut e = find_effect(DEVICE_SCENE).unwrap().instance();
    for (k, v) in set {
        let p = e.params.get_mut(*k).unwrap_or_else(|| panic!("no param {k}"));
        p.value = match p.value {
            ParamValue::Choice(_) => ParamValue::Choice(*v as u32),
            ParamValue::Bool(_) => ParamValue::Bool(*v != 0.0),
            _ => ParamValue::Float(*v),
        };
    }
    e
}

/// A camera straight in front, no floor, no reflection: the screen shows the picture as it is.
fn flat(set: &[(&str, f64)]) -> EffectInstance {
    let mut e = inst(&[("cam_yaw", 0.0), ("cam_pitch", 0.0), ("reflection", 0.0), ("contact_shadow", 0.0), ("floor_shadow", 0.0)]);
    for (k, v) in set {
        e = with(e, k, *v);
    }
    e
}

fn with(mut e: EffectInstance, k: &str, v: f64) -> EffectInstance {
    let one = inst(&[(k, v)]);
    e.params.insert(k.into(), one.params[k].clone());
    e
}

fn shot(clip: &Image, e: &EffectInstance, w: usize, h: usize) -> Image {
    render(clip, e, Tick::ZERO, &Frame::new(w, h))
}

/// Four flat quadrants: red, green over blue, white.
fn quadrants(w: usize, h: usize) -> Image {
    let mut img = Image::new(w, h);
    for y in 0..h {
        for x in 0..w {
            let c = match (x * 2 < w, y * 2 < h) {
                (true, true) => [1.0, 0.0, 0.0, 1.0],
                (false, true) => [0.0, 1.0, 0.0, 1.0],
                (true, false) => [0.0, 0.0, 1.0, 1.0],
                (false, false) => [1.0, 1.0, 1.0, 1.0],
            };
            img.px[(y * w + x) * 4..(y * w + x) * 4 + 4].copy_from_slice(&c);
        }
    }
    img
}

/// Where a screen point (−1…1 right and up) lands in the frame.
fn screen_px(e: &EffectInstance, clip: (usize, usize), frame: &Frame, u: f32, v: f32) -> [f32; 2] {
    let s = Scene::eval(e, Tick::ZERO);
    let cam = Camera::new(&s.camera, frame.w, frame.h, frame.par);
    cam.project(screen_point(&s, clip, frame, u, v).unwrap()).unwrap()
}

const DEVICES: usize = 4;

#[test]
fn a_centred_camera_puts_the_screen_corners_where_the_geometry_says() {
    let frame = Frame::new(960, 540);
    let white = Image::filled(200, 100, [1.0; 4]);
    for d in 0..DEVICES {
        let e = flat(&[("device", d as f64), ("fit", 2.0), ("lid_angle", 90.0)]);
        let img = shot(&white, &e, 960, 540);
        let (tl, br) = (screen_px(&e, (200, 100), &frame, -1.0, 1.0), screen_px(&e, (200, 100), &frame, 1.0, -1.0));
        assert!((tl[0] + br[0] - 960.0).abs() < 0.1, "device {d} is centred: {tl:?} {br:?}");
        let mid = ((tl[1] + br[1]) / 2.0) as usize;
        let white_at = |x: f32, y: f32| img.get(x as usize, y as usize)[0] > 0.98;
        // white starts within a pixel of the projected edges, in the middle of each side
        assert!(white_at(tl[0] + 1.5, mid as f32) && !white_at(tl[0] - 1.5, mid as f32), "device {d}: left edge {tl:?}");
        assert!(white_at(br[0] - 1.5, mid as f32) && !white_at(br[0] + 1.5, mid as f32), "device {d}: right edge {br:?}");
        assert!(white_at(480.0, tl[1] + 1.5) && !white_at(480.0, tl[1] - 1.5), "device {d}: top edge {tl:?}");
        assert!(white_at(480.0, br[1] - 1.5) && !white_at(480.0, br[1] + 1.5), "device {d}: bottom edge {br:?}");
        // nothing outside the device
        assert_eq!(img.get(2, 2), [0.0; 4]);
    }
}

#[test]
fn the_picture_is_upright_and_not_mirrored_on_every_device() {
    let clip = quadrants(400, 300);
    let frame = Frame::new(960, 540);
    for d in 0..DEVICES {
        for yaw in [0.0, 35.0, -35.0] {
            let e = flat(&[("device", d as f64), ("fit", 2.0), ("cam_yaw", yaw), ("cam_pitch", 12.0)]);
            let img = shot(&clip, &e, 960, 540);
            let at = |u: f32, v: f32| {
                let p = screen_px(&e, (400, 300), &frame, u, v);
                img.get(p[0] as usize, p[1] as usize).map(|c| c > 0.5)
            };
            assert_eq!(at(-0.5, 0.5), [true, false, false, true], "device {d} yaw {yaw}: top left is red");
            assert_eq!(at(0.5, 0.5), [false, true, false, true], "device {d} yaw {yaw}: top right is green");
            assert_eq!(at(-0.5, -0.5), [false, false, true, true], "device {d} yaw {yaw}: bottom left is blue");
            assert_eq!(at(0.5, -0.5), [true; 4], "device {d} yaw {yaw}: bottom right is white");
            // on screen, left is left
            assert!(screen_px(&e, (400, 300), &frame, -0.5, 0.0)[0] < screen_px(&e, (400, 300), &frame, 0.5, 0.0)[0]);
        }
    }
}

#[test]
fn fit_keeps_the_clip_aspect_and_match_clip_leaves_no_bars() {
    // a white 16:9 clip on the 4:3 tablet
    let white = Image::filled(320, 180, [1.0; 4]);
    let bright = |img: &Image| {
        let (mut lo, mut hi) = ([usize::MAX; 2], [0usize; 2]);
        for y in 0..img.h {
            for x in 0..img.w {
                let p = img.get(x, y);
                if p[0] > 0.97 && p[2] > 0.97 {
                    (lo, hi) = ([lo[0].min(x), lo[1].min(y)], [hi[0].max(x), hi[1].max(y)]);
                }
            }
        }
        (hi[0] - lo[0] + 1) as f32 / (hi[1] - lo[1] + 1) as f32
    };
    for (d, shape) in [(3.0, 0.0), (0.0, 0.0), (1.0, 1.0)] {
        let e = flat(&[("device", d), ("lid_angle", 90.0), ("screen_shape", shape)]);
        let a = bright(&shot(&white, &e, 1920, 1080));
        assert!((a - 16.0 / 9.0).abs() < 0.03, "device {d}: shown at {a}");
    }
    // matched: the clip reaches the screen's corners' edges, no bar above it
    let e = flat(&[("device", 3.0), ("screen_shape", 1.0)]);
    let p = screen_px(&e, (320, 180), &Frame::new(960, 540), 0.0, 0.97);
    assert!(shot(&white, &e, 960, 540).get(p[0] as usize, p[1] as usize)[0] > 0.97);
    let e = flat(&[("device", 3.0)]);
    let p = screen_px(&e, (320, 180), &Frame::new(960, 540), 0.0, 0.97);
    assert!(shot(&white, &e, 960, 540).get(p[0] as usize, p[1] as usize)[0] < 0.05, "fit leaves a black bar on a 4:3 screen");
}

#[test]
fn keyframes_move_the_camera() {
    let clip = quadrants(200, 100);
    let mut e = inst(&[]);
    let mut p = Param::new(ParamValue::Float(0.0));
    for (t, v) in [(0, -30.0), (100, 30.0)] {
        p.put_keyframe(Tick(t), ParamValue::Float(v));
    }
    e.params.insert("cam_yaw".into(), p);
    let at = |t: i64| render(&clip, &e, Tick(t), &Frame::new(320, 180));
    let still = |yaw: f64| shot(&clip, &inst(&[("cam_yaw", yaw)]), 320, 180);
    assert_eq!(at(0), still(-30.0));
    assert_eq!(at(50), still(0.0));
    assert_eq!(at(100), still(30.0));
    assert_ne!(at(0), at(50));
}

/// Mean absolute difference in display-encoded values.
fn difference(a: &Image, b: &Image) -> f32 {
    assert_eq!((a.w, a.h), (b.w, b.h));
    let (a, b) = (a.to_rgba8(), b.to_rgba8());
    a.iter().zip(&b).map(|(x, y)| (f32::from(*x) - f32::from(*y)).abs()).sum::<f32>() / a.len() as f32
}

#[test]
fn half_and_quarter_resolution_show_the_same_scene() {
    let clip = ui_picture(1920, 1200, false);
    for d in 0..DEVICES {
        let e = inst(&[("device", d as f64), ("background", 2.0), ("floor_reflection", 30.0)]);
        let full = shot(&clip, &e, 1920, 1080);
        let half = shot(&clip.downsample2(), &e, 960, 540);
        let quarter = shot(&clip.downsample2().downsample2(), &e, 480, 270);
        let (h, q) = (difference(&full.downsample2(), &half), difference(&full.downsample2().downsample2(), &quarter));
        assert!(h < 1.2 && q < 2.0, "device {d}: ½ differs by {h}, ¼ by {q} (of 255)");
    }
}

#[test]
fn hostile_parameters_never_panic_and_stay_finite() {
    let clip = quadrants(37, 19);
    let def = find_effect(DEVICE_SCENE).unwrap();
    let check = |clip: &Image, e: &EffectInstance, w: usize, h: usize, what: &str| {
        let img = shot(clip, e, w, h);
        assert_eq!((img.w, img.h), (w, h), "{what}");
        assert!(img.px.iter().all(|v| v.is_finite() && *v >= 0.0), "{what}: a value is not a colour");
        assert!(img.px.as_chunks::<4>().0.iter().all(|p| p[3] <= 1.0 + 1e-4), "{what}: alpha above 1");
    };
    let values = [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 0.0, -1.0, 1e30, -1e30, 1e-30, 90.0, 180.0, 360.0];
    // every parameter meets every value, and the devices take turns
    for (n, p) in def.params.iter().filter(|p| matches!(p.kind, ParamKind::Float { .. } | ParamKind::Angle)).enumerate() {
        for (m, v) in values.into_iter().enumerate() {
            let d = (n + m) % DEVICES;
            let mut e = inst(&[("device", d as f64), ("floor_reflection", 40.0), ("background", 3.0)]);
            e.params.get_mut(p.id).unwrap().value = ParamValue::Float(v);
            check(&clip, &e, 48, 27, &format!("device {d} {} = {v}", p.id));
        }
    }
    for p in def.params.iter().filter(|p| matches!(p.kind, ParamKind::Color)) {
        let mut e = inst(&[("background", 2.0)]);
        e.params.get_mut(p.id).unwrap().value = ParamValue::Color([f32::NAN, 1e30, -5.0, f32::INFINITY]);
        check(&clip, &e, 48, 27, p.id);
    }
    for p in def.params.iter().filter(|p| matches!(p.kind, ParamKind::Choice(_))) {
        let mut e = inst(&[]);
        e.params.get_mut(p.id).unwrap().value = ParamValue::Choice(u32::MAX);
        check(&clip, &e, 48, 27, p.id);
        e.params.get_mut(p.id).unwrap().value = ParamValue::Text("x".into());
        check(&clip, &e, 48, 27, p.id);
    }
    // the eye inside the device, on its glass, and everything missing
    for dist in [1.0, 2.0, 5.0, 40.0] {
        check(&clip, &inst(&[("cam_distance", dist), ("cam_yaw", 0.0), ("floor_reflection", 100.0)]), 64, 36, "inside");
    }
    let mut bare = inst(&[]);
    bare.params.clear();
    check(&clip, &bare, 64, 36, "no parameters");
    // tiny pictures and frames, a very long clip
    let dot = Image::filled(1, 1, [0.5, 0.5, 0.5, 1.0]);
    for (w, h) in [(1, 1), (1, 40), (40, 1), (3, 2)] {
        check(&dot, &inst(&[("background", 2.0)]), w, h, "tiny");
    }
    check(&Image::filled(4000, 1, [1.0; 4]), &inst(&[("screen_shape", 1.0), ("fit", 1.0)]), 64, 36, "a line");
    assert_eq!(shot(&Image::new(0, 0), &inst(&[]), 8, 8), Image::new(8, 8));
}

#[test]
fn background_and_shadow_are_where_they_should_be() {
    let clip = quadrants(160, 100);
    // transparent: nothing above the device, a soft darkening under it
    let img = shot(&clip, &inst(&[("device", 1.0)]), 480, 270);
    assert_eq!(img.get(3, 3), [0.0; 4]);
    let shaded = |img: &Image| (0..img.w).map(|x| img.get(x, img.h * 9 / 10)).filter(|p| p[3] > 0.02 && p[3] < 1.0 && p[0] == 0.0).count();
    assert!(shaded(&img) > 50, "a floor shadow under the laptop");
    let none = shot(&clip, &inst(&[("device", 1.0), ("contact_shadow", 0.0), ("floor_shadow", 0.0)]), 480, 270);
    assert_eq!(shaded(&none), 0);
    // any background is opaque
    for bg in [1.0, 2.0, 3.0] {
        let img = shot(&clip, &inst(&[("background", bg)]), 160, 90);
        assert!(img.px.as_chunks::<4>().0.iter().all(|p| (p[3] - 1.0).abs() < 1e-4));
    }
}

#[test]
fn a_mirrored_floor_shows_the_device_upside_down() {
    let clip = quadrants(160, 100);
    let plain = shot(&clip, &inst(&[("device", 2.0), ("contact_shadow", 0.0), ("floor_shadow", 0.0)]), 480, 270);
    let glossy = shot(&clip, &inst(&[("device", 2.0), ("contact_shadow", 0.0), ("floor_shadow", 0.0), ("floor_reflection", 100.0)]), 480, 270);
    let below = |img: &Image| (0..img.w).filter(|x| img.get(*x, 264)[3] > 0.01).count();
    assert_eq!(below(&plain), 0);
    assert!(below(&glossy) > 20, "the stand's reflection reaches below it");
    // and the device itself is untouched
    assert_eq!(plain.get(240, 100), glossy.get(240, 100));
}

// ---------------------------------------------------------------- pictures to look at

fn rect(img: &mut Image, r: [f32; 4], color: [f32; 3]) {
    let c = dec(color);
    let (w, h) = (img.w as f32, img.h as f32);
    for y in (r[1].max(0.0) as usize)..((r[1] + r[3]).min(h) as usize) {
        for x in (r[0].max(0.0) as usize)..((r[0] + r[2]).min(w) as usize) {
            let i = (y * img.w + x) * 4;
            img.px[i..i + 4].copy_from_slice(&[c[0], c[1], c[2], 1.0]);
        }
    }
}

/// An app window with small text, hairlines and a grid, drawn at `w` × `h`.
fn ui_picture(w: usize, h: usize, phone: bool) -> Image {
    let (fw, fh) = (w as f32, h as f32);
    let mut img = Image::new(w, h);
    let text = |img: &mut Image, s: &str, x: f32, y: f32, px: f32, c: [f32; 3]| {
        let look = TextLook {
            family: "Inter",
            pos: filmcraft_geom::Vec2::new(f64::from(x), f64::from(y)),
            px,
            align: 0,
            color: [c[0], c[1], c[2], 1.0],
            box_alpha: 0.0,
        };
        draw_text(img, s, look);
    };
    let (ink, soft, accent) = ([0.10, 0.12, 0.16], [0.42, 0.46, 0.53], [0.20, 0.38, 0.92]);
    rect(&mut img, [0.0, 0.0, fw, fh], [0.965, 0.970, 0.980]);
    let u = if phone { fw / 390.0 } else { fw / 1440.0 };
    if phone {
        text(&mut img, "Good morning", 24.0 * u, 92.0 * u, 26.0 * u, ink);
        text(&mut img, "Thursday 14 May", 24.0 * u, 122.0 * u, 13.0 * u, soft);
        for (i, (a, b)) in
            [("Open invoices", "12 waiting"), ("Paid this week", "8 460.00"), ("New customers", "31"), ("Support queue", "4 unread")].iter().enumerate()
        {
            let y = (150.0 + i as f32 * 96.0) * u;
            rect(&mut img, [20.0 * u, y, 350.0 * u, 84.0 * u], [1.0, 1.0, 1.0]);
            rect(&mut img, [20.0 * u, y, 4.0 * u, 84.0 * u], accent);
            text(&mut img, a, 40.0 * u, y + 28.0 * u, 15.0 * u, ink);
            text(&mut img, b, 40.0 * u, y + 56.0 * u, 12.0 * u, soft);
            text(&mut img, "Details", 310.0 * u, y + 42.0 * u, 12.0 * u, accent);
        }
        rect(&mut img, [20.0 * u, 560.0 * u, 350.0 * u, 48.0 * u], accent);
        text(&mut img, "Send reminder", 146.0 * u, 584.0 * u, 15.0 * u, [1.0; 3]);
        for i in 0..14 {
            let bar = 30.0 + ((i * 37) % 90) as f32;
            rect(&mut img, [(26.0 + i as f32 * 25.0) * u, (770.0 - bar) * u, 14.0 * u, bar * u], [0.55, 0.68, 0.98]);
        }
        rect(&mut img, [20.0 * u, 771.0 * u, 350.0 * u, u.max(1.0)], soft);
    } else {
        rect(&mut img, [0.0, 0.0, 232.0 * u, fh], [0.105, 0.125, 0.175]);
        text(&mut img, "Ledgerly", 28.0 * u, 44.0 * u, 20.0 * u, [1.0; 3]);
        for (i, s) in ["Overview", "Invoices", "Customers", "Products", "Reports", "Automation", "Team", "Settings"].iter().enumerate() {
            let y = (96.0 + i as f32 * 40.0) * u;
            if i == 1 {
                rect(&mut img, [14.0 * u, y - 16.0 * u, 204.0 * u, 32.0 * u], [0.20, 0.24, 0.34]);
            }
            text(&mut img, s, 30.0 * u, y, 13.0 * u, [0.80, 0.84, 0.90]);
        }
        text(&mut img, "Invoices", 268.0 * u, 52.0 * u, 26.0 * u, ink);
        text(&mut img, "Everything you have sent, and what is still open.", 268.0 * u, 82.0 * u, 13.0 * u, soft);
        rect(&mut img, [1252.0 * u, 34.0 * u, 150.0 * u, 36.0 * u], accent);
        text(&mut img, "New invoice", 1288.0 * u, 52.0 * u, 13.0 * u, [1.0; 3]);
        rect(&mut img, [268.0 * u, 110.0 * u, 1134.0 * u, 250.0 * u], [1.0; 3]);
        for i in 0..=5 {
            rect(&mut img, [292.0 * u, (136.0 + i as f32 * 38.0) * u, 1086.0 * u, u.max(1.0)], [0.89, 0.91, 0.94]);
        }
        for i in 0..36 {
            let bar = 40.0 + 60.0 * (i as f32 * 0.5).sin() + (i % 5) as f32 * 14.0 + i as f32 * 1.4;
            rect(
                &mut img,
                [(300.0 + i as f32 * 30.0) * u, (326.0 - bar.max(4.0)) * u, 18.0 * u, bar.max(4.0) * u],
                if i % 9 == 0 { accent } else { [0.62, 0.72, 0.98] },
            );
        }
        rect(&mut img, [268.0 * u, 380.0 * u, 1134.0 * u, 490.0 * u], [1.0; 3]);
        for (x, s) in [(292.0, "Number"), (420.0, "Customer"), (700.0, "Issued"), (860.0, "Due"), (1020.0, "Status"), (1250.0, "Amount")] {
            text(&mut img, s, x * u, 404.0 * u, 11.0 * u, soft);
        }
        for i in 0..11 {
            let y = (436.0 + i as f32 * 38.0) * u;
            rect(&mut img, [292.0 * u, y - 18.0 * u, 1086.0 * u, u.max(1.0)], [0.91, 0.925, 0.95]);
            let who = ["Aster Bakery", "Northfold Studio", "Quill & Co", "Harbour Cycles", "Meridian Labs"][i % 5];
            for (x, s) in [
                (292.0, format!("INV-{:04}", 2041 - i * 3)),
                (420.0, who.to_string()),
                (700.0, format!("{:02} May 2026", 28 - i)),
                (860.0, format!("{:02} Jun 2026", 27 - i)),
                (1250.0, format!("{}.{:02}", 1280 + i * 317, (i * 29) % 100)),
            ] {
                text(&mut img, &s, x * u, y, 12.0 * u, ink);
            }
            let (label, c) = if i % 3 == 0 { ("Open", [0.80, 0.46, 0.08]) } else { ("Paid", [0.10, 0.55, 0.34]) };
            text(&mut img, label, 1020.0 * u, y, 12.0 * u, c);
        }
    }
    img
}

fn out_dir() -> Option<std::path::PathBuf> {
    std::env::var_os("DEVICE3D_OUT").map(std::path::PathBuf::from)
}

fn save(img: &Image, name: &str) {
    let Some(dir) = out_dir() else { return };
    let rgba = img.to_rgba8();
    image::save_buffer(dir.join(format!("{name}.png")), &rgba, img.w as u32, img.h as u32, image::ColorType::Rgba8).unwrap();
}

/// Renders every device at 1080p from several angles into `DEVICE3D_OUT`, and times them.
/// `DEVICE3D_OUT=… cargo test --release -p filmcraft-render device3d::tests::samples -- --ignored --nocapture`
#[test]
#[ignore = "writes pictures to look at"]
fn samples() {
    let desktop = ui_picture(2880, 1800, false);
    let wide = ui_picture(2560, 1440, false);
    let phone = ui_picture(1170, 2532, true);
    let names = ["phone", "laptop", "monitor", "tablet"];
    let bg = [("background", 2.0)];
    for (d, name) in names.iter().enumerate() {
        let clip = match d {
            0 => &phone,
            1 => &desktop,
            _ => &wide,
        };
        for (i, (yaw, pitch)) in [(0.0, 0.0), (24.0, 10.0), (-38.0, 18.0), (152.0, 14.0), (62.0, 30.0)].into_iter().enumerate() {
            let e = inst(&[("device", d as f64), ("cam_yaw", yaw), ("cam_pitch", pitch), bg[0]]);
            save(&shot(clip, &e, 1920, 1080), &format!("{name}_{i}"));
        }
    }
}

/// Milliseconds per 1080p frame for each device (best and median of 15).
#[test]
#[ignore = "timing; run alone on an idle machine"]
fn timing() {
    let clips = [ui_picture(1170, 2532, true), ui_picture(1920, 1200, false), ui_picture(1920, 1080, false), ui_picture(1920, 1080, false)];
    for (d, clip) in clips.iter().enumerate() {
        for (what, set) in [
            ("default", vec![]),
            ("gradient + reflection", vec![("background", 2.0), ("floor_reflection", 40.0)]),
            ("close-up", vec![("background", 2.0), ("cam_distance", 45.0)]),
        ] {
            let mut e = inst(&[("device", d as f64)]);
            for (k, v) in &set {
                e = with(e, k, *v);
            }
            let mut ms: Vec<f64> = (0..15)
                .map(|_| {
                    let t = Instant::now();
                    std::hint::black_box(shot(clip, &e, 1920, 1080));
                    t.elapsed().as_secs_f64() * 1e3
                })
                .collect();
            ms.sort_by(f64::total_cmp);
            println!("device {d} {what}: best {:.1} ms, median {:.1} ms", ms[0], ms[7]);
        }
    }
}

// ---- a model of the user's own

/// A file that is deleted with the test it is for.
struct Model(std::path::PathBuf);

impl Drop for Model {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// A model of one square, 2 by 2, turned to the viewer, in a file of its own.
fn own_model(color: [f32; 3], more: impl Fn(&mut serde_json::Value)) -> Model {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let (mut doc, bin) = gltf::tests::square();
    doc["materials"][0]["pbrMetallicRoughness"]["baseColorFactor"] = serde_json::json!([color[0], color[1], color[2], 1.0]);
    more(&mut doc);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let file = Model(std::env::temp_dir().join(format!("sutra-motion-model-{}-{n}.glb", std::process::id())));
    std::fs::write(&file.0, gltf::tests::glb(&doc, &bin)).unwrap();
    file
}

fn with_model(e: &mut EffectInstance, file: &str, screen: f64) {
    e.params.insert("device".into(), Param::new(ParamValue::Choice(OWN_MODEL)));
    e.params.insert(MODEL_FILE.into(), Param::new(ParamValue::Text(file.into())));
    e.params.insert(MODEL_SCREEN.into(), Param::new(ParamValue::Float(screen)));
}

#[test]
fn an_own_model_shows_the_clip_upright_on_the_chosen_material_or_its_own_colour() {
    let clip = quadrants(400, 300);
    let frame = Frame::new(960, 540);
    let file = own_model([0.9, 0.05, 0.05], |_| ());
    for yaw in [0.0, 30.0, -30.0] {
        let mut e = flat(&[("fit", 2.0), ("cam_yaw", yaw), ("cam_pitch", 10.0)]);
        with_model(&mut e, file.0.to_str().unwrap(), 1.0);
        let img = shot(&clip, &e, 960, 540);
        let at = |u: f32, v: f32| {
            let p = screen_px(&e, (400, 300), &frame, u, v);
            img.get(p[0] as usize, p[1] as usize).map(|c| c > 0.5)
        };
        assert_eq!([at(-0.5, 0.5), at(0.5, 0.5)], [[true, false, false, true], [false, true, false, true]], "yaw {yaw}: red, then green, at the top");
        assert_eq!([at(-0.5, -0.5), at(0.5, -0.5)], [[false, false, true, true], [true; 4]], "yaw {yaw}: blue, then white, below");
        assert_eq!(img.get(2, 2), [0.0; 4], "nothing beside it");
        // without a screen the material itself is seen, in the same place
        let middle = screen_px(&e, (400, 300), &frame, 0.3, -0.3);
        with_model(&mut e, file.0.to_str().unwrap(), 0.0);
        let c = shot(&clip, &e, 960, 540).get(middle[0] as usize, middle[1] as usize);
        assert!(c[0] > 0.2 && c[0] > c[1] * 4.0 && c[0] > c[2] * 4.0 && c[3] == 1.0, "yaw {yaw}: its own red, not {c:?}");
    }
}

#[test]
fn a_back_is_empty_unless_the_material_has_two_sides() {
    let clip = Image::filled(64, 64, [1.0; 4]);
    for two in [false, true] {
        let file = own_model([0.1, 0.8, 0.1], |d| d["materials"][0]["doubleSided"] = serde_json::json!(two));
        let mut e = flat(&[("cam_yaw", 180.0)]);
        with_model(&mut e, file.0.to_str().unwrap(), 0.0);
        assert_eq!(shot(&clip, &e, 320, 180).get(160, 90)[3] > 0.5, two);
    }
}

#[test]
fn without_its_model_the_clip_is_shown_as_it_is_and_the_reason_is_known() {
    let clip = quadrants(400, 225);
    let (_, before) = model_troubles(u64::MAX);
    let gone = std::env::temp_dir().join("sutra-motion-no-such-model.glb");
    let mut e = flat(&[]);
    with_model(&mut e, gone.to_str().unwrap(), 1.0);
    let img = shot(&clip, &e, 800, 450);
    assert_eq!([img.get(100, 100), img.get(700, 400)].map(|c| c.map(|v| v > 0.5)), [[true, false, false, true], [true; 4]]);
    let (said, _) = model_troubles(before);
    assert!(said.iter().any(|s| s.contains("no-such-model.glb") && s.contains("missing")), "{said:?}");
}

/// An export starts with many threads that all want the same model, some of them inside the pool that
/// reading a model could use itself.
#[test]
fn a_model_that_many_ask_for_at_once_is_read_once_and_nobody_waits_for_themselves() {
    use rayon::prelude::*;
    for round in 0..4 {
        let file = own_model([0.2, 0.2, 0.9], |d| d["nodes"][0]["name"] = serde_json::json!(round));
        let name = file.0.to_str().unwrap();
        let ask = |i: usize| imported::find(name, (i % 2 == 0).then_some(0)).unwrap().read_as();
        let (mut all, more) = rayon::join(
            || (0..64).into_par_iter().map(ask).collect::<Vec<_>>(),
            || std::thread::scope(|s| (0..8).map(|i| s.spawn(move || ask(i))).collect::<Vec<_>>().into_iter().map(|t| t.join().unwrap()).collect::<Vec<_>>()),
        );
        all.extend(more);
        assert!(all.iter().all(|a| *a == all[0]), "round {round}: read {} times", all.iter().collect::<std::collections::HashSet<_>>().len());
    }
    // a file that cannot be used is an answer for all of them as well
    let bad = own_model([1.0; 3], |d| d["asset"]["version"] = serde_json::json!("1.0"));
    (0..32).into_par_iter().for_each(|_| assert!(imported::find(bad.0.to_str().unwrap(), None).unwrap_err().contains("1.0")));
}
