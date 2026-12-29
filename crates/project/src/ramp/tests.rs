use super::*;
use crate::{ParamValue, TrackItem};
use filmcraft_time::{FrameRate, TICKS_PER_SECOND};
use proptest::prelude::*;

const F: i64 = TICKS_PER_SECOND / 30;

fn key(time: i64, percent: f64, interp: Interpolation) -> Keyframe {
    let mut k = Keyframe::new(Tick(time), ParamValue::Float(percent));
    k.interp = interp;
    k
}

/// A clip of `dur` ticks from media time `source_in` with these speed keyframes.
fn clip(source_in: i64, dur: i64, speed: f64, reverse: bool, keys: Vec<Keyframe>) -> TrackItem {
    let mut it: TrackItem = serde_json::from_value(serde_json::json!({
        "id": 1, "item": 2, "name": "c", "label": "Violet", "start": 0, "duration": dur, "source_in": source_in, "speed": speed,
        "reverse": reverse, "enabled": true, "effects": []
    }))
    .unwrap();
    let mut e = crate::find_effect("time_remap").unwrap().instance();
    e.params.get_mut("speed").unwrap().keyframes = keys;
    it.effects.push(e);
    it
}

fn at(it: &TrackItem, frame: i64) -> f64 {
    it.moving_source_time_at(Tick(frame * F)).0 as f64 / F as f64
}

#[test]
fn held_speeds_play_each_stretch_of_media_at_its_own_speed() {
    use Interpolation::Hold;
    // media 0..30 at 100 % (30 frames), 30..90 at 300 % (20 frames), then 50 %
    let it = clip(0, 200 * F, 1.0, false, vec![key(0, 100.0, Hold), key(30 * F, 300.0, Hold), key(90 * F, 50.0, Hold)]);
    let seen: Vec<f64> = [0, 29, 30, 31, 49, 50, 51, 52, 60].iter().map(|f| at(&it, *f)).collect();
    assert_eq!(seen, [0.0, 29.0, 30.0, 33.0, 87.0, 90.0, 90.5, 91.0, 95.0]);
    // the clip's constant speed multiplies the ramp
    let twice = clip(0, 200 * F, 2.0, false, vec![key(0, 100.0, Hold), key(30 * F, 300.0, Hold), key(90 * F, 50.0, Hold)]);
    assert_eq!([15, 16, 25, 26].map(|f| at(&twice, f)), [30.0, 36.0, 90.0, 91.0]);
    // before the first keyframe its speed holds, and keyframes before the in point count
    let late = clip(60 * F, 100 * F, 1.0, false, vec![key(80 * F, 200.0, Hold)]);
    assert_eq!([0, 5, 10, 20].map(|f| at(&late, f)), [60.0, 70.0, 80.0, 100.0]);
    assert_eq!(late.source_out(), Tick(260 * F));
}

#[test]
fn a_linear_ramp_follows_the_logarithm_and_meets_its_keyframes() {
    use Interpolation::Linear;
    // 100 % to 300 % over media 0..60: ∫ dm / (1 + 2m/60) = 30 ln 3 frames
    let it = clip(0, 200 * F, 1.0, false, vec![key(0, 100.0, Linear), key(60 * F, 300.0, Linear)]);
    let end = 30.0 * 3f64.ln();
    let clock = it.ramp_clock().unwrap();
    let span = clock.timeline_span(Tick(0).into(), Tick(60 * F).into()) / F as f64;
    assert!((span - end).abs() < 1e-9, "{span} {end}");
    for f in [1, 10, 20, 32] {
        let expect = 30.0 * ((f as f64 / 30.0).exp() - 1.0);
        assert!((at(&it, f) - expect).abs() < 1e-6, "frame {f}: {} {expect}", at(&it, f));
    }
    assert!((at(&it, 40) - (60.0 + (40.0 - end) * 3.0)).abs() < 1e-6);
}

#[test]
fn a_speed_of_zero_or_less_plays_at_the_slowest_speed_and_never_stops_or_reverses() {
    use Interpolation::{Hold, Linear};
    let it = clip(0, 2000 * F, 1.0, false, vec![key(0, 100.0, Hold), key(10 * F, 0.0, Hold), key(20 * F, -400.0, Hold), key(30 * F, 100.0, Hold)]);
    // ten media frames at 1 % are a thousand timeline frames
    assert_eq!([10, 1010].map(|f| at(&it, f)), [10.0, 20.0]);
    assert_eq!(it.ramp_clock().unwrap().timeline_span(Tick(10 * F).into(), Tick(30 * F).into()), 2000.0 * F as f64);
    // a line from 100 % to -100 % reaches the floor at 99/200 of the way
    let keys = vec![key(0, 100.0, Linear), key(200 * F, -100.0, Linear)];
    let r = SpeedRamp::compile(&keys).unwrap();
    assert!((r.speed_at(Tick(50 * F).into()) - 0.5).abs() < 1e-12);
    assert_eq!(r.speed_at(Tick(150 * F).into()), MIN_RAMP_SPEED);
    let expect = 100.0 * 100f64.ln() + 101.0 * 100.0;
    assert!((r.warp(Tick(200 * F).into()) / F as f64 - expect).abs() < 1e-6);
}

#[test]
fn eased_segments_match_the_value_the_parameter_shows() {
    use Interpolation::*;
    for interp in [Bezier, AutoBezier, ContinuousBezier, EaseIn, EaseOut] {
        let keys = vec![key(0, 40.0, interp), key(90 * F, 350.0, interp)];
        let param = Param { value: ParamValue::Float(100.0), keyframes: keys.clone() };
        let r = SpeedRamp::compile(&keys).unwrap();
        // the speed is the parameter's, and the integral that of its inverse (midpoint rule)
        let (n, mut sum) = (90 * 400, 0.0);
        for i in 0..n {
            let m = Tick(90 * F / n * i + 90 * F / n / 2);
            let v = param.f64_at(m) / 100.0;
            sum += 90.0 / n as f64 / v;
            assert!((r.speed_at(m.into()) - v).abs() < 2e-3, "{interp:?} at {i}: {} {v}", r.speed_at(m.into()));
        }
        let w = r.warp(Tick(90 * F).into()) / F as f64;
        assert!((w - sum).abs() < 1e-3, "{interp:?}: {w} {sum}");
    }
}

#[test]
fn a_disabled_effect_and_a_static_value_do_not_ramp() {
    let mut it = clip(7, 100, 1.0, false, vec![]);
    it.effects[0].params.get_mut("speed").unwrap().value = ParamValue::Float(300.0);
    assert!(!it.is_ramped());
    assert_eq!((it.moving_source_time_at(Tick(10)), it.source_out()), (Tick(17), Tick(107)));
    let mut it = clip(0, 100, 1.0, false, vec![key(0, 300.0, Interpolation::Hold)]);
    assert_eq!(it.source_out(), Tick(300));
    it.effects[0].enabled = false;
    assert_eq!(it.source_out(), Tick(100));
}

#[test]
fn a_changed_ramp_is_not_served_from_the_cache() {
    let a = clip(0, 100, 1.0, false, vec![key(0, 200.0, Interpolation::Linear)]);
    let b = clip(0, 100, 1.0, false, vec![key(0, 400.0, Interpolation::Linear)]);
    for _ in 0..3 {
        assert_eq!((a.source_out(), b.source_out()), (Tick(200), Tick(400)));
    }
    // more ramps than the cache holds
    for i in 1..100 {
        assert_eq!(clip(0, 100, 1.0, false, vec![key(0, 100.0 + i as f64, Interpolation::Linear)]).source_out(), Tick(100 + i));
    }
}

fn interp() -> impl Strategy<Value = Interpolation> {
    prop::sample::select(Interpolation::ALL.to_vec())
}

/// 1 to 6 keyframes on whole or broken media frames, speeds from below zero to 1000 %.
fn keys() -> impl Strategy<Value = Vec<Keyframe>> {
    let speed = prop_oneof![Just(100.0), Just(50.0), Just(33.3), Just(300.0), Just(0.0), 5.0..1000.0f64, -50.0..20.0f64];
    let gap = prop_oneof![(1..90i64).prop_map(|f| f * F), F / 7..60 * F];
    prop::collection::vec((gap, speed, interp()), 1..6).prop_map(|v| {
        let mut t = -20 * F;
        v.into_iter()
            .map(|(gap, speed, interp)| {
                t += gap;
                key(t, speed, interp)
            })
            .collect()
    })
}

fn any_clip() -> impl Strategy<Value = TrackItem> {
    let speed = prop_oneof![Just(1.0), Just(2.0), Just(0.5), 0.1..4.0f64];
    (keys(), 0..200 * F, 2 * F..400 * F, speed, any::<bool>()).prop_map(|(k, src, dur, speed, reverse)| clip(src, dur, speed, reverse, k))
}

/// The two pieces of `it` cut at `cut`, as the edit crate cuts it.
fn split(it: &TrackItem, cut: Tick) -> (TrackItem, TrackItem) {
    let (mut l, mut r) = (it.clone(), it.clone());
    l.duration = cut;
    r.start = it.start + cut;
    r.duration = it.duration - cut;
    if it.reverse {
        l.advance_in(r.duration)
    } else {
        r.advance_in(cut)
    }
    (l, r)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(400))]

    #[test]
    fn media_time_never_goes_back_and_never_jumps(it in any_clip(), a in 0.0..1.0f64, step in 0i64..3 * F) {
        let t = Tick((it.duration.0 as f64 * a) as i64);
        let (m0, m1) = (it.moving_source_time_at(t), it.moving_source_time_at(t + Tick(step)));
        let moved = if it.reverse { m0 - m1 } else { m1 - m0 };
        prop_assert!(moved.0 >= 0, "{moved:?}");
        prop_assert!(moved.0 as f64 <= step as f64 * it.speed * 10.0 + 2.0, "jumped {moved:?} in {step}");
        // two neighbouring ticks, across keyframes too
        let next = it.moving_source_time_at(t + Tick(1));
        prop_assert!((next - m0).0.abs() as f64 <= it.speed * 10.0 + 2.0);
    }

    #[test]
    fn the_two_directions_are_inverse_and_exact_at_keyframes(it in any_clip(), a in 0.0..1.0f64) {
        let clock = it.ramp_clock().unwrap();
        let t = Tick((it.duration.0 as f64 * a) as i64);
        let m = clock.position_at(t);
        let back = clock.played_at(m);
        prop_assert!((back - t.0 as f64).abs() < 2.0, "{back} {t:?}");
        let ramp = SpeedRamp::of(it.ramp_param().unwrap()).unwrap();
        for k in &it.ramp_param().unwrap().keyframes {
            let hit = ramp.unwarp(ramp.warp(k.time.into()));
            prop_assert_eq!(hit.tick, k.time);
            prop_assert!(hit.frac.abs() < 1e-2);
            // and the speed on both sides of the keyframe is the parameter's
            let v = k.value.as_f64().unwrap() / 100.0;
            prop_assert!((ramp.speed_at(k.time.into()) - v.clamp(MIN_RAMP_SPEED, MAX_RAMP_SPEED)).abs() < 1e-9);
        }
        let shown = it.moving_source_time_at(t);
        let again = it.moving_source_time_at(it.timeline_time_of(shown));
        prop_assert!((again - shown).0.abs() as f64 <= it.speed * 10.0 + 1.0, "{again:?} {shown:?}");
    }

    /// Cut anywhere, and cut a piece again: together the pieces show the frames the whole clip shows.
    #[test]
    fn split_pieces_show_exactly_the_frames_of_the_whole(it in any_clip(), a in 0.0..1.0f64, b in 0.0..1.0f64, ntsc in any::<bool>()) {
        let rate = if ntsc { FrameRate::new(30000, 1001) } else { FrameRate::new(30, 1) };
        let frames = rate.frame_at(it.duration).max(2);
        let cut = rate.tick_of(1 + (a * (frames - 2) as f64) as i64).min(it.duration - Tick(1));
        let (l, r) = split(&it, cut);
        let rest = r.duration;
        let (r, last) = if rest > rate.tick_of(2) { let (x, y) = split(&r, Tick((rest.0 as f64 * b) as i64).max(Tick(1)).min(rest - Tick(1))); (x, Some(y)) } else { (r, None) };
        for f in 0..frames {
            let t = rate.tick_of(f);
            let Some(piece) = [Some(&l), Some(&r), last.as_ref()].into_iter().flatten().find(|p| p.start <= t && t < p.end()) else { continue };
            let (whole, part) = (it.moving_source_time_at(t), piece.moving_source_time_at(t));
            // the arithmetic of the two paths may round one tick apart: compare what is on screen
            prop_assert!((whole - part).0.abs() <= 1, "frame {}: {:?} {:?}", f, whole, part);
            prop_assert_eq!(rate.frame_at(whole + Tick(1)), rate.frame_at(part + Tick(1)));
        }
    }

    /// Without keyframes every answer is the one the constant speed has always given.
    #[test]
    fn an_unramped_clip_is_untouched(src in -100 * F..1000 * F, dur in 1..1000 * F, speed in -9.0..9.0f64, reverse in any::<bool>(), t in -100 * F..1100 * F) {
        let it = clip(src, dur, speed, reverse, vec![]);
        let scale = |d: i64| (d as f64 * speed.abs()).round() as i64;
        let old = if reverse { src + scale(dur) - scale(t) - 1 } else { src + scale(t) };
        prop_assert_eq!(it.moving_source_time_at(Tick(t)), Tick(old));
        prop_assert_eq!(it.source_out(), Tick(src + scale(dur)));
        prop_assert_eq!(it.media_after(Tick(src), Tick(t)), Tick(src + scale(t)));
        let mut cut = it.clone();
        cut.advance_in(Tick(t));
        prop_assert_eq!((cut.source_in, cut.source_in_frac), (Tick(src + scale(t)), 0.0));
    }
}
