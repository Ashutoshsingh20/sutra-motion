use super::*;
use crate::{Edge, EditCtx, TrimMode, rate_stretch_items, razor, ripple_trim_group, roll, set_speed, slide, slip, trim};
use filmcraft_project::{Interpolation, ItemId, Label, ParamValue, Project, SequenceSettings, find_effect};
use filmcraft_time::FrameRate;
use proptest::prelude::*;

const R: FrameRate = FrameRate::FPS_24;
/// Media frames of every source.
const MEDIA: i64 = 1000;

fn f(n: i64) -> Tick {
    R.tick_of(n)
}

fn media(_: ItemId) -> Option<Tick> {
    Some(f(MEDIA))
}

fn ctx(next: &mut u64) -> EditCtx<'_> {
    EditCtx { next_id: next, media_duration: &media, media_start: &|_| Tick::ZERO, min_duration: f(1) }
}

fn key(frame: i64, percent: f64, interp: Interpolation) -> Keyframe {
    let mut k = Keyframe::new(f(frame), ParamValue::Float(percent));
    k.interp = interp;
    k
}

fn clip(id: u64, start: i64, dur: i64, src: i64) -> TrackItem {
    TrackItem {
        custom_label_color: None,
        id: ClipId(id),
        item: ItemId(1),
        name: String::new(),
        label: Label::Iris,
        start: f(start),
        duration: f(dur),
        source_in: f(src),
        source_in_frac: 0.0,
        speed: 1.0,
        reverse: false,
        enabled: true,
        link: None,
        group: None,
        effects: vec![find_effect("time_remap").unwrap().instance()],
        markers: vec![],
        gain_db: 0.0,
        frame_hold: None,
        scale_to_frame: false,
        essential: None,
        multicam: None,
        time_interpolation: Default::default(),
        maintain_pitch: false,
        hold_filters: false,
        field_options: None,
        source_channels: Vec::new(),
        audio_stream: 0,
        graphic: None,
    }
}

fn set_keys(it: &mut TrackItem, keys: Vec<Keyframe>) {
    it.effect_mut("time_remap").unwrap().param_mut("speed").unwrap().keyframes = keys;
}

/// V1 holds `video`, A1 holds `audio` (without a Time Remapping effect, like a real sound clip).
fn seq(video: Vec<TrackItem>, audio: Vec<TrackItem>) -> Sequence {
    let mut p = Project::new("t");
    let s = p.new_sequence("s", SequenceSettings { frame_rate: R, ..Default::default() }, 2, 2, None);
    let mut q = p.sequence(s).unwrap().clone();
    q.video_tracks[0].items = video;
    q.audio_tracks[0].items = audio
        .into_iter()
        .map(|mut a| {
            a.effects.retain(|e| e.effect != "time_remap" || e.is_animated());
            a
        })
        .collect();
    q.check().unwrap();
    q
}

/// Change the speed keyframes of `id` as one edit of `q`.
fn ramp(q: &mut Sequence, id: u64, keys: Vec<Keyframe>) {
    let before = q.clone();
    set_keys(q.find_item_mut(ClipId(id)).unwrap().1, keys);
    fit_ramped_clips(&before, &before, q);
    q.check().unwrap();
}

fn item(q: &Sequence, id: u64) -> &TrackItem {
    q.find_item(ClipId(id)).unwrap().1
}

/// `(track, frame) → media tick` for every frame of the sequence that shows a clip.
fn picture(q: &Sequence) -> Vec<Vec<Option<Tick>>> {
    let end = q.all_tracks().map(|t| R.frame_at(t.end()) + 1).max().unwrap_or(0);
    q.all_tracks().map(|t| (0..end).map(|n| t.item_at(f(n)).map(|i| i.source_time_at(f(n)))).collect()).collect()
}

/// The media frame at each frame of track 0 in `range`, to a tenth.
fn shown(q: &Sequence, range: std::ops::Range<i64>) -> Vec<f64> {
    range.map(|n| q.video_tracks[0].item_at(f(n)).map_or(-1.0, |i| (i.source_time_at(f(n)).0 as f64 / f(1).0 as f64 * 10.0).round() / 10.0)).collect()
}

fn same(a: &[Option<Tick>], b: &[Option<Tick>]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| matches!((a, b), (None, None)) || matches!((a, b), (Some(a), Some(b)) if (*a - *b).0.abs() <= 1))
}

use Interpolation::{Bezier, Hold, Linear};

#[test]
fn a_ramp_keeps_the_media_and_changes_the_length_and_nothing_ripples() {
    let mut q = seq(vec![clip(1, 0, 90, 10), clip(2, 200, 10, 0)], vec![]);
    let before = q.clone();
    // media 10..40 at 100 %, 40..100 at 300 %: 30 + 20 frames
    ramp(&mut q, 1, vec![key(0, 100.0, Hold), key(40, 300.0, Hold)]);
    let it = item(&q, 1);
    assert_eq!((it.start, it.duration, it.source_in, it.source_out()), (f(0), f(50), f(10), f(100)));
    assert_eq!(item(&q, 2).start, f(200));
    // slower: 30 + 120 frames
    ramp(&mut q, 1, vec![key(0, 100.0, Hold), key(40, 50.0, Hold)]);
    assert_eq!((item(&q, 1).duration, item(&q, 1).source_out()), (f(150), f(100)));
    // and without keyframes it is the clip it was
    ramp(&mut q, 1, vec![]);
    assert_eq!(q, before);
}

#[test]
fn a_slower_clip_ends_where_the_next_one_starts() {
    let mut q = seq(vec![clip(1, 0, 90, 0), clip(2, 100, 10, 0)], vec![]);
    ramp(&mut q, 1, vec![key(0, 50.0, Hold)]);
    assert_eq!((item(&q, 1).duration, item(&q, 1).source_out(), item(&q, 2).start), (f(100), f(50), f(100)));
}

/// Dragging a value makes one edit per step: a clip its neighbour cut short on the way grows back.
#[test]
fn a_drag_is_measured_from_where_it_began() {
    let mut q = seq(vec![clip(1, 0, 90, 0), clip(2, 100, 10, 0)], vec![]);
    let start = q.clone();
    for percent in [80.0, 20.0, 60.0, 150.0, 100.0] {
        let before = q.clone();
        set_keys(q.find_item_mut(ClipId(1)).unwrap().1, vec![key(0, percent, Hold)]);
        fit_ramped_clips(&before, &start, &mut q);
        let whole = 90.0 / percent * 100.0;
        assert_eq!(item(&q, 1).duration, f((whole as i64).min(100)), "{percent}");
    }
}

#[test]
fn linked_sound_takes_the_ramp_and_locked_or_unlinked_sound_does_not() {
    let pair = |link: Option<u64>| {
        let (mut v, mut a) = (clip(1, 20, 90, 0), clip(2, 20, 90, 0));
        (v.link, a.link) = (link, link);
        seq(vec![v], vec![a])
    };
    let keys = vec![key(0, 100.0, Linear), key(30, 300.0, Bezier), key(80, 50.0, Linear)];
    let mut q = pair(Some(7));
    let before = q.clone();
    ramp(&mut q, 1, keys.clone());
    let (v, a) = (item(&q, 1), item(&q, 2));
    assert!(v.duration != f(90));
    assert_eq!((a.start, a.duration, a.source_in), (v.start, v.duration, v.source_in));
    for n in 20..60 {
        assert_eq!(a.source_time_at(f(n)), v.source_time_at(f(n)));
    }
    // the sound loses the effect with the last keyframe
    ramp(&mut q, 1, vec![]);
    assert_eq!(q, before);
    let mut q = pair(None);
    ramp(&mut q, 1, keys.clone());
    assert_eq!(item(&q, 2).duration, f(90));
    let mut q = pair(Some(7));
    q.audio_tracks[0].locked = true;
    ramp(&mut q, 1, keys);
    assert_eq!(item(&q, 2), item(&before, 2));
}

/// The sound of a split edit starts before its picture and ends after it, and a recorder's time code
/// starts elsewhere: at every moment both must still play what they played together.
#[test]
fn split_edits_and_separate_recorders_stay_in_sync() {
    let (mut v, mut a) = (clip(1, 60, 60, 100), clip(2, 40, 100, 80 + 500));
    a.item = ItemId(9);
    (v.link, a.link) = (Some(7), Some(7));
    for reverse in [false, true] {
        let (mut v, mut a) = (v.clone(), a.clone());
        (v.reverse, a.reverse) = (reverse, reverse);
        if reverse {
            // at frame 60 the picture shows media 160 going down, the sound 660
            a.source_in = f(80 + 500);
        }
        let mut q = seq(vec![v], vec![a]);
        ramp(&mut q, 1, vec![key(90, 200.0, Linear), key(130, 80.0, Bezier), key(150, 200.0, Hold)]);
        let (v, a) = (item(&q, 1), item(&q, 2));
        assert_eq!(v.start, f(60));
        assert!(a.start > f(40) && a.start < f(60) && a.end() > v.end(), "{:?} {:?}", a.start, a.end());
        for n in 60..R.frame_at(v.end()) {
            assert!((a.source_time_at(f(n)) - v.source_time_at(f(n)) - f(500)).0.abs() <= 1, "frame {n} reverse {reverse}");
        }
        assert!((a.source_out() - f(680)).0.abs() <= 2 && (a.source_in - f(580)).0.abs() <= 2);
    }
}

#[test]
fn sound_with_no_room_is_cut_and_still_in_sync() {
    let (mut v, mut a) = (clip(1, 60, 60, 100), clip(2, 40, 100, 80));
    (v.link, a.link) = (Some(7), Some(7));
    let mut q = seq(vec![v], vec![clip(3, 0, 38, 0), a, clip(4, 145, 20, 0)]);
    ramp(&mut q, 1, vec![key(0, 50.0, Hold)]);
    let (v, a) = (item(&q, 1), item(&q, 2));
    assert_eq!((v.start, v.duration), (f(60), f(120)));
    // ideally from frame 20 to 220: what is left lies between its neighbours
    assert_eq!((a.start, a.end()), (f(38), f(145)));
    for n in 60..145 {
        assert_eq!(a.source_time_at(f(n)), v.source_time_at(f(n)), "frame {n}");
    }
}

/// `set_speed` and rate stretch multiply the ramp and keep the media.
#[test]
fn a_constant_speed_multiplies_the_ramp() {
    let mut q = seq(vec![clip(1, 0, 90, 10)], vec![]);
    ramp(&mut q, 1, vec![key(0, 100.0, Hold), key(40, 300.0, Hold)]);
    let mut n = 100;
    set_speed(&mut q, ClipId(1), 0.5, false, false, &mut ctx(&mut n)).unwrap();
    assert_eq!((item(&q, 1).duration, item(&q, 1).source_out()), (f(100), f(100)));
    assert_eq!(shown(&q, 58..63), [39.0, 39.5, 40.0, 41.5, 43.0]);
    let speed = rate_stretch_items(&mut q, &[ClipId(1)], Edge::Out, f(-75), &mut ctx(&mut n)).unwrap();
    assert_eq!((speed, item(&q, 1).duration, item(&q, 1).source_out()), (2.0, f(25), f(100)));
    assert_eq!(shown(&q, 14..17), [38.0, 40.0, 46.0]);
}

#[test]
fn trims_stop_at_the_media_as_the_ramp_plays_it() {
    let mut q = seq(vec![clip(1, 100, 90, 40)], vec![]);
    ramp(&mut q, 1, vec![key(0, 50.0, Hold), key(100, 400.0, Hold)]);
    let mut n = 100;
    // 40 media frames before the in point at 50 % are 80 frames of timeline
    assert_eq!(trim(&mut q, ClipId(1), Edge::In, TrimMode::Regular, f(-95), &mut ctx(&mut n)).unwrap(), f(-80));
    assert_eq!(item(&q, 1).source_in, Tick::ZERO);
    // 870 media frames after the out point at 400 % are 217.5
    let d = trim(&mut q, ClipId(1), Edge::Out, TrimMode::Regular, f(500), &mut ctx(&mut n)).unwrap();
    assert_eq!(d, Tick(f(435).0 / 2));
    assert_eq!(item(&q, 1).source_out(), f(MEDIA));
    // slipped to the end, the clip still ends inside the media
    let mut q = seq(vec![clip(1, 0, 90, 40)], vec![]);
    ramp(&mut q, 1, vec![key(0, 50.0, Hold), key(100, 400.0, Hold)]);
    let len = item(&q, 1).duration;
    slip(&mut q, ClipId(1), f(5000), &mut ctx(&mut n)).unwrap();
    assert_eq!((item(&q, 1).duration, item(&q, 1).source_out()), (len, f(MEDIA)));
}

fn any_ramp() -> impl Strategy<Value = Vec<Keyframe>> {
    let interp = prop::sample::select(Interpolation::ALL.to_vec());
    let speed = prop_oneof![Just(100.0), Just(33.3), Just(400.0), 20.0..500.0f64];
    prop::collection::vec((1..60i64, speed, interp), 1..5).prop_map(|v| {
        let mut t = 180;
        v.into_iter()
            .map(|(gap, s, i)| {
                t += gap;
                key(t, s, i)
            })
            .collect()
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(200))]

    /// A cut changes nothing on screen, however often, and joining the pieces gives the clip back.
    #[test]
    fn cuts_through_a_ramp_change_no_frame(keys in any_ramp(), reverse in any::<bool>(), cuts in prop::collection::vec(1..60i64, 1..4)) {
        let mut c = clip(1, 0, 120, 190);
        c.reverse = reverse;
        let mut q = seq(vec![c], vec![]);
        ramp(&mut q, 1, keys);
        let whole = q.clone();
        let mut n = 100;
        for c in cuts {
            razor(&mut q, &[], f(c), &mut ctx(&mut n));
        }
        q.check().unwrap();
        let (a, b) = (picture(&whole), picture(&q));
        prop_assert!(same(&a[0], &b[0]));
        crate::through::join_through_edits(&mut q, &[]);
        prop_assert_eq!(q.video_tracks[0].items.len(), 1);
        prop_assert!(same(&a[0], &picture(&q)[0]));
    }

    /// Every trim of a ramped clip between two others keeps the frames outside the edit.
    #[test]
    fn trims_keep_every_frame_outside_the_edit(keys in any_ramp(), reverse in any::<bool>(), op in 0..6usize, d in -12..12i64) {
        let mut c = clip(2, 40, 120, 190);
        c.reverse = reverse;
        let mut q = seq(vec![clip(1, 0, 40, 100), c], vec![]);
        ramp(&mut q, 2, keys);
        let end = item(&q, 2).end();
        // the next clip starts on the cut, wherever the ramp puts it
        let mut next = clip(3, 0, 60, 300);
        next.start = end;
        q.video_tracks[0].items.push(next);
        let whole = q.clone();
        let at = |q: &Sequence, t: Tick| q.video_tracks[0].item_at(t).map(|i| (i.id, i.source_time_at(t)));
        let mut n = 100;
        let c = &mut ctx(&mut n);
        // (applied delta, edit range, shift of what follows)
        let (lo, hi, shift) = match op {
            0 => { let d = trim(&mut q, ClipId(2), Edge::In, TrimMode::Regular, f(d.abs()), c).unwrap(); (f(40), f(40) + d, Tick::ZERO) }
            1 => { let d = trim(&mut q, ClipId(2), Edge::Out, TrimMode::Regular, f(-d.abs()), c).unwrap(); (end + d, end, Tick::ZERO) }
            2 => { let d = ripple_trim_group(&mut q, &[ClipId(2)], Edge::Out, f(d), c).unwrap(); (end.min(end + d), end, d) }
            3 => { let d = ripple_trim_group(&mut q, &[ClipId(2)], Edge::In, f(d), c).unwrap(); (f(40), f(40) + d.max(Tick::ZERO), -d) }
            4 => { let d = roll(&mut q, ClipId(1), ClipId(2), f(d), c).unwrap(); (f(40).min(f(40) + d), f(40).max(f(40) + d), Tick::ZERO) }
            _ => { let d = roll(&mut q, ClipId(2), ClipId(3), f(d), c).unwrap(); (end.min(end + d), end.max(end + d), Tick::ZERO) }
        };
        q.check().unwrap();
        for n in 0..R.frame_at(end) + 60 {
            let t = f(n);
            if t >= lo && t < hi { continue }
            let to = if t >= hi { t + shift } else { t };
            let (a, b) = (at(&whole, t), at(&q, to));
            match (a, b) {
                (Some(a), Some(b)) => prop_assert!(a.0 == b.0 && (a.1 - b.1).0.abs() <= 1, "op {} frame {}: {:?} {:?}", op, n, a, b),
                (a, b) => prop_assert_eq!(a, b, "op {} frame {}", op, n),
            }
        }
    }

    /// Sliding a clip between two ramped ones, and slipping one, move no other frame.
    #[test]
    fn slides_and_slips_keep_the_neighbours(keys in any_ramp(), d in -15..15i64) {
        let mut q = seq(vec![clip(1, 0, 120, 190), clip(2, 500, 30, 0), clip(3, 530, 120, 190)], vec![]);
        ramp(&mut q, 1, keys.clone());
        ramp(&mut q, 3, keys);
        // the ramped clip before it ends where the middle one starts
        let end = item(&q, 1).end();
        for i in &mut q.video_tracks[0].items[1..] {
            i.start = i.start - f(500) + end;
        }
        let whole = q.clone();
        let mut n = 100;
        let moved = slide(&mut q, ClipId(2), f(d), &mut ctx(&mut n)).unwrap();
        q.check().unwrap();
        prop_assert_eq!(item(&q, 3).end(), item(&whole, 3).end());
        for id in [1, 3] {
            let (a, b) = (item(&whole, id), item(&q, id));
            for n in 0..R.frame_at(item(&whole, 3).end()) {
                let t = f(n);
                if a.start <= t && t < a.end() && b.start <= t && t < b.end() {
                    prop_assert!((a.source_time_at(t) - b.source_time_at(t)).0.abs() <= 1, "clip {} frame {} moved {:?}", id, n, moved);
                }
            }
        }
        let before = q.clone();
        slip(&mut q, ClipId(1), f(d), &mut ctx(&mut n)).unwrap();
        prop_assert_eq!((item(&q, 1).start, item(&q, 1).duration), (item(&before, 1).start, item(&before, 1).duration));
        prop_assert_eq!(&q.video_tracks[0].items[1..], &before.video_tracks[0].items[1..]);
    }
}
