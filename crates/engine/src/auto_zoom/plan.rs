//! Where to zoom: a pure function from a pointer track to zoom segments.
//!
//! 1. Each click is a moment; so is each place the pointer rested long enough, when asked for.
//! 2. Moments closer together in time than it takes to zoom out, wait the cooldown and zoom in
//!    again share one segment.
//! 3. Within a segment, clicks that stay comfortably in view share one stop. A click that would
//!    not is a new stop, which the view pans to.
//! 4. A segment with too few clicks for the chosen sensitivity is left out.
//!
//! Times are microseconds of the recording, positions its pixels.

use serde::{Deserialize, Serialize};

use crate::capture::click_track::ClickTrack;

/// How the camera moves between two views.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Easing {
    Linear,
    /// Gentle start and stop.
    #[default]
    Smooth,
    /// Quick start, long settle.
    Snappy,
}

impl Easing {
    pub const ALL: [Easing; 3] = [Easing::Smooth, Easing::Snappy, Easing::Linear];
    pub fn id(self) -> &'static str {
        match self {
            Easing::Linear => "linear",
            Easing::Smooth => "smooth",
            Easing::Snappy => "snappy",
        }
    }
    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|e| e.id().eq_ignore_ascii_case(id))
    }
    pub fn label(self) -> &'static str {
        match self {
            Easing::Linear => "Linear",
            Easing::Smooth => "Smooth",
            Easing::Snappy => "Snappy",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Options {
    /// 0 (only busy moments) to 1 (every click, short rests).
    pub sensitivity: f64,
    /// Magnification while zoomed in: 1.1 to 6.
    pub depth: f64,
    /// Seconds the view stays after the last moment.
    pub hold: f64,
    /// Seconds a move takes.
    pub ease: f64,
    pub easing: Easing,
    /// Least seconds between two zooms.
    pub cooldown: f64,
    pub clicks: bool,
    /// Also suggest a zoom where the pointer rested.
    pub dwell: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self { sensitivity: 0.5, depth: 1.8, hold: 1.6, ease: 0.6, easing: Easing::Smooth, cooldown: 1.0, clicks: true, dwell: false }
    }
}

impl Options {
    /// Every value in its range; anything that is not a number becomes the default.
    pub fn sane(self) -> Self {
        let d = Self::default();
        let fix = |v: f64, d: f64, lo: f64, hi: f64| if v.is_finite() { v.clamp(lo, hi) } else { d };
        Self {
            sensitivity: fix(self.sensitivity, d.sensitivity, 0.0, 1.0),
            depth: fix(self.depth, d.depth, 1.1, 6.0),
            hold: fix(self.hold, d.hold, 0.2, 30.0),
            ease: fix(self.ease, d.ease, 0.1, 5.0),
            cooldown: fix(self.cooldown, d.cooldown, 0.0, 60.0),
            ..self
        }
    }
    /// Clicks a segment needs.
    fn needed(&self) -> usize {
        match self.sensitivity {
            s if s >= 0.5 => 1,
            s if s >= 0.2 => 2,
            _ => 3,
        }
    }
    /// Seconds the pointer has to rest.
    fn rest(&self) -> f64 {
        2.8 - 2.0 * self.sensitivity
    }
}

/// Why a zoom is suggested.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Reason {
    Clicks { count: usize },
    Rest { seconds: f64 },
    Manual,
}

impl Reason {
    /// Shown with the suggestion.
    pub fn label(&self) -> String {
        match self {
            Reason::Clicks { count: 1 } => "1 click".into(),
            Reason::Clicks { count } => format!("{count} clicks"),
            Reason::Rest { seconds } => format!("pointer rested {seconds:.1} s"),
            Reason::Manual => "added by hand".into(),
        }
    }
}

/// A place the view settles on.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Stop {
    /// When the view has arrived.
    pub at: i64,
    /// The centre of the view, inside the picture so far that no edge shows.
    pub x: f64,
    pub y: f64,
}

/// One zoom: in, along its stops, and out again.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Segment {
    /// The view starts to move in here, …
    pub start: i64,
    /// … and is back at the whole picture here.
    pub end: i64,
    pub depth: f64,
    /// Microseconds of one move.
    pub ease: i64,
    pub easing: Easing,
    pub stops: Vec<Stop>,
    pub reason: Reason,
}

/// The view centre nearest to (`x`, `y`) that keeps a view of 1/`depth` of the picture inside it.
pub fn view_center(x: f64, y: f64, depth: f64, width: f64, height: f64) -> (f64, f64) {
    let axis = |v: f64, size: f64| {
        let half = size / depth.max(1.0) / 2.0;
        if v.is_finite() { v.clamp(half, (size - half).max(half)) } else { size / 2.0 }
    };
    (axis(x, width), axis(y, height))
}

/// A click this far from the view's centre (as a share of half the view) still sits comfortably.
const COMFORT: f64 = 0.7;
/// The view is in place this long before the click it is for.
const LEAD: i64 = 150_000;
/// A quicker move is a jump (0.1 s).
const SHORTEST_MOVE: i64 = 100_000;
/// A pointer that rests longer than this was left alone, not pointing at something.
const LONGEST_REST: f64 = 12.0;

#[derive(Clone, Copy, Debug)]
struct Moment {
    /// The view has to be there from `at` …
    at: i64,
    /// … and stays at least until here.
    until: i64,
    x: f64,
    y: f64,
    rest: Option<f64>,
}

fn us(seconds: f64) -> i64 {
    (seconds * 1e6).round() as i64
}

/// Places where the pointer rested, with nothing clicked meanwhile.
fn rests(track: &ClickTrack, o: &Options) -> Vec<Moment> {
    let radius = f64::from(track.width.max(track.height)) * 0.012;
    let need = us(o.rest());
    let mut out = Vec::new();
    let s = &track.samples;
    let mut i = 0;
    while let Some(&(t0, x0, y0)) = s.get(i) {
        let mut j = i + 1;
        while s.get(j).is_some_and(|p| (p.1 - x0).hypot(p.2 - y0) <= radius) {
            j += 1;
        }
        // the pointer stays at its last sample until the end of the recording
        let end = if j < s.len() { s.get(j - 1).map_or(t0, |p| p.0) } else { track.duration_us.max(t0) };
        let long = end - t0;
        let clicked = track.clicks.iter().any(|c| c.t >= t0 && c.t <= end);
        // resting before anything moved is the recording starting, not pointing
        if i > 0 && long >= need && long <= us(LONGEST_REST) && !clicked {
            out.push(Moment { at: t0 + need / 2, until: end, x: x0, y: y0, rest: Some(long as f64 / 1e6) });
        }
        i = j;
    }
    out
}

/// The zooms `options` make of `track`: in time order, never overlapping, at least the cooldown
/// apart, inside the recording, and with every view inside the picture.
pub fn plan(track: &ClickTrack, options: Options) -> Vec<Segment> {
    let o = options.sane();
    let (w, h) = (f64::from(track.width), f64::from(track.height));
    if w < 2.0 || h < 2.0 {
        return Vec::new();
    }
    let mut moments: Vec<Moment> = Vec::new();
    if o.clicks {
        let inside = |c: &&crate::capture::click_track::Click| c.x.is_finite() && c.y.is_finite() && c.t >= 0;
        moments.extend(track.clicks.iter().filter(inside).map(|c| Moment { at: c.t, until: c.t, x: c.x, y: c.y, rest: None }));
    }
    if o.dwell {
        moments.extend(rests(track, &o));
    }
    moments.sort_by_key(|m| m.at);
    let end_of_track = track.duration_us.max(moments.last().map_or(0, |m| m.until));
    let (ease, hold, cooldown) = (us(o.ease), us(o.hold), us(o.cooldown));
    // a view has to hold until its moment and still move out: later than this there is no room
    let latest = end_of_track - (ease / 2).max(SHORTEST_MOVE);
    moments.retain(|m| m.at <= latest);
    for m in &mut moments {
        m.until = m.until.min(latest);
    }

    let mut out: Vec<Segment> = Vec::new();
    let mut i = 0;
    while let Some(first) = moments.get(i) {
        // gather the moments that come before this zoom is over and the next may start
        let mut last_until = first.until;
        let mut j = i + 1;
        while let Some(m) = moments.get(j) {
            let over = last_until + hold + ease + cooldown;
            if m.at - LEAD - ease >= over {
                break;
            }
            last_until = last_until.max(m.until);
            j += 1;
        }
        let group = moments.get(i..j).unwrap_or_default();
        i = j;
        let clicks = group.iter().filter(|m| m.rest.is_none()).count();
        let rest = group.iter().filter_map(|m| m.rest).fold(0.0f64, f64::max);
        if clicks < o.needed() && rest == 0.0 {
            continue;
        }
        let floor = out.last().map_or(0, |s| s.end + cooldown);
        let reason = if clicks > 0 { Reason::Clicks { count: clicks } } else { Reason::Rest { seconds: rest } };
        if let Some(s) = segment(group, &o, (w, h), (floor, end_of_track), (ease, hold), reason) {
            out.push(s);
        }
    }
    out
}

/// One segment along `group`, from `floor` at the earliest to `limit` at the latest.
fn segment(group: &[Moment], o: &Options, (w, h): (f64, f64), (floor, limit): (i64, i64), (ease, hold): (i64, i64), reason: Reason) -> Option<Segment> {
    let first = group.first()?;
    let last = group.iter().map(|m| m.until).max()?;
    let end = (last + hold + ease).min(limit);
    let start = (first.at - LEAD - ease).max(floor);
    // the move out starts after the last moment, not before it
    let ease = ease.min(end - last).min((end - start) / 2);
    if ease < SHORTEST_MOVE {
        return None;
    }
    // clicks that share a stop: the view is centred on the middle of them all
    struct Cluster {
        at: i64,
        x: (f64, f64),
        y: (f64, f64),
    }
    let half = (w / o.depth / 2.0 * COMFORT, h / o.depth / 2.0 * COMFORT);
    let mut clusters: Vec<Cluster> = Vec::new();
    for m in group {
        if let Some(c) = clusters.last_mut() {
            let (x, y) = ((c.x.0.min(m.x), c.x.1.max(m.x)), (c.y.0.min(m.y), c.y.1.max(m.y)));
            if x.1 - x.0 <= 2.0 * half.0 && y.1 - y.0 <= 2.0 * half.1 {
                (c.x, c.y) = (x, y);
                continue;
            }
        }
        clusters.push(Cluster { at: m.at, x: (m.x, m.x), y: (m.y, m.y) });
    }
    let mut stops: Vec<Stop> = Vec::new();
    for c in &clusters {
        let (x, y) = view_center((c.x.0 + c.x.1) / 2.0, (c.y.0 + c.y.1) / 2.0, o.depth, w, h);
        // a pan takes `ease` too, and can only start once the view has arrived at the stop before
        let at = match stops.last() {
            None => start + ease,
            Some(before) => (c.at - LEAD).max(before.at + ease),
        };
        if at > end - ease {
            break; // no time left to go there and come back
        }
        if stops.last().is_some_and(|b| (b.x - x).abs() < 1.0 && (b.y - y).abs() < 1.0) {
            continue; // near an edge two clusters can give the same view
        }
        stops.push(Stop { at, x, y });
    }
    if stops.is_empty() {
        return None;
    }
    Some(Segment { start, end, depth: o.depth, ease, easing: o.easing, stops, reason })
}

/// A zoom placed by hand: settled on (`x`, `y`) at `at`, cut to `duration`.
pub fn manual(at: i64, x: f64, y: f64, size: (f64, f64), duration: i64, options: Options) -> Option<Segment> {
    let o = options.sane();
    let (ease, hold) = (us(o.ease), us(o.hold));
    let start = (at - ease).max(0);
    let end = (at.max(start + ease) + hold + ease).min(duration.max(0));
    let ease = ease.min((end - start) / 2);
    if ease < 50_000 || size.0 < 2.0 || size.1 < 2.0 {
        return None;
    }
    let (x, y) = view_center(x, y, o.depth, size.0, size.1);
    Some(Segment { start, end, depth: o.depth, ease, easing: o.easing, stops: vec![Stop { at: start + ease, x, y }], reason: Reason::Manual })
}

/// The view (depth, centre) every keyframe time of a segment settles on: whole picture, stops
/// (arrive and leave), whole picture. Depth 1 is the whole picture.
pub fn views(s: &Segment) -> Vec<(i64, f64, Option<(f64, f64)>)> {
    let mut v = vec![(s.start, 1.0, None)];
    for (i, stop) in s.stops.iter().enumerate() {
        v.push((stop.at, s.depth, Some((stop.x, stop.y))));
        // stay until the next move starts
        let leave = s.stops.get(i + 1).map_or(s.end - s.ease, |next| next.at - s.ease);
        if leave > stop.at {
            v.push((leave, s.depth, Some((stop.x, stop.y))));
        }
    }
    v.push((s.end, 1.0, None));
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::click_track::{Button, Click};

    fn track(seconds: f64, clicks: &[(f64, f64, f64)]) -> ClickTrack {
        ClickTrack {
            duration_us: us(seconds),
            clicks: clicks.iter().map(|&(t, x, y)| Click { t: us(t), x, y, button: Button::Left, up: None }).collect(),
            ..ClickTrack::new(1920, 1080)
        }
    }

    fn check(track: &ClickTrack, o: Options, plan: &[Segment]) {
        let o = o.sane();
        let (w, h) = (f64::from(track.width), f64::from(track.height));
        let mut before: Option<&Segment> = None;
        for s in plan {
            assert!(s.start >= 0 && s.end <= track.duration_us && s.start < s.end, "{s:?}");
            if let Some(b) = before {
                assert!(s.start - b.end >= us(o.cooldown), "cooldown: {b:?} {s:?}");
            }
            let mut last = s.start;
            for stop in &s.stops {
                assert!(stop.at - last >= s.ease, "a move is cut short: {s:?}");
                last = stop.at;
                let (vw, vh) = (w / s.depth, h / s.depth);
                assert!(stop.x - vw / 2.0 >= -1e-6 && stop.x + vw / 2.0 <= w + 1e-6, "view leaves the picture: {s:?}");
                assert!(stop.y - vh / 2.0 >= -1e-6 && stop.y + vh / 2.0 <= h + 1e-6, "view leaves the picture: {s:?}");
            }
            assert!(s.end - s.ease >= last, "{s:?}");
            let v = views(s);
            assert!(v.windows(2).all(|p| p[0].0 < p[1].0), "keyframe times rise: {v:?}");
            before = Some(s);
        }
    }

    #[test]
    fn one_click_makes_one_zoom_that_is_in_place_when_it_happens() {
        let t = track(10.0, &[(4.0, 960.0, 540.0)]);
        let p = plan(&t, Options::default());
        check(&t, Options::default(), &p);
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].stops, vec![Stop { at: us(3.85), x: 960.0, y: 540.0 }]);
        assert_eq!(p[0].end, us(4.0 + 1.6 + 0.6));
        assert_eq!(p[0].reason, Reason::Clicks { count: 1 });
        assert!(plan(&track(10.0, &[]), Options::default()).is_empty());
    }

    #[test]
    fn a_click_in_the_corner_keeps_the_view_inside_the_picture() {
        let t = track(10.0, &[(4.0, 0.0, 1080.0)]);
        let p = plan(&t, Options { depth: 2.0, ..Default::default() });
        check(&t, Options::default(), &p);
        assert_eq!((p[0].stops[0].x, p[0].stops[0].y), (480.0, 810.0));
    }

    #[test]
    fn nearby_clicks_share_one_stop_and_a_far_one_pans() {
        let t = track(20.0, &[(4.0, 900.0, 500.0), (4.8, 1000.0, 560.0), (6.5, 200.0, 200.0)]);
        let p = plan(&t, Options::default());
        check(&t, Options::default(), &p);
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].stops.len(), 2, "{p:?}");
        assert_eq!((p[0].stops[0].x, p[0].stops[0].y), (950.0, 530.0), "centred on both");
        assert_eq!(p[0].stops[1].at, us(6.35), "there before the click");
        assert_eq!(p[0].reason, Reason::Clicks { count: 3 });
    }

    #[test]
    fn distant_moments_are_separate_zooms_and_the_cooldown_merges_them() {
        let t = track(30.0, &[(4.0, 900.0, 500.0), (9.0, 900.0, 500.0)]);
        assert_eq!(plan(&t, Options::default()).len(), 2);
        let o = Options { cooldown: 5.0, ..Default::default() };
        let p = plan(&t, o);
        check(&t, o, &p);
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].stops.len(), 1, "the same place needs no second stop");
    }

    #[test]
    fn sensitivity_decides_how_busy_a_moment_must_be() {
        let t = track(60.0, &[(4.0, 900.0, 500.0), (20.0, 900.0, 500.0), (20.5, 910.0, 500.0), (40.0, 1.0, 1.0), (40.4, 1.0, 1.0), (40.8, 1.0, 1.0)]);
        let n = |s: f64| plan(&t, Options { sensitivity: s, ..Default::default() }).len();
        assert_eq!((n(1.0), n(0.5), n(0.3), n(0.0)), (3, 3, 2, 1));
    }

    #[test]
    fn a_resting_pointer_is_suggested_only_when_asked_for() {
        let mut t = track(20.0, &[]);
        // still at first, then moves to (1500, 300), rests 3 s, moves on, and is left alone
        t.samples = vec![(0, 100.0, 100.0), (us(3.0), 100.0, 100.0), (us(3.5), 1500.0, 300.0), (us(6.5), 1500.0, 300.0), (us(7.0), 300.0, 900.0)];
        assert!(plan(&t, Options::default()).is_empty());
        let o = Options { dwell: true, ..Default::default() };
        let p = plan(&t, o);
        check(&t, o, &p);
        assert_eq!(p.len(), 1, "{p:?}");
        assert!(matches!(p[0].reason, Reason::Rest { seconds } if (seconds - 3.0).abs() < 0.01));
        assert!((p[0].stops[0].x - 1386.6).abs() < 1.0, "{p:?}");
        // a click there makes it a click moment instead
        t.clicks = vec![Click { t: us(5.0), x: 1500.0, y: 300.0, button: Button::Left, up: None }];
        assert!(matches!(plan(&t, o)[0].reason, Reason::Clicks { count: 1 }));
    }

    #[test]
    fn a_click_at_the_very_start_or_end_never_leaves_the_recording() {
        for at in [0.0, 0.05, 0.4, 9.2, 9.9, 9.999, 10.0] {
            let t = track(10.0, &[(at, 300.0, 300.0)]);
            check(&t, Options::default(), &plan(&t, Options::default()));
        }
        assert_eq!(plan(&track(10.0, &[(0.0, 300.0, 300.0)]), Options::default()).len(), 1);
        assert!(plan(&track(10.0, &[(9.999, 300.0, 300.0)]), Options::default()).is_empty());
        // busy until the end: the zoom stays for what there is room for
        let t = track(10.0, &[(6.0, 300.0, 300.0), (7.0, 300.0, 300.0), (9.99, 1800.0, 900.0)]);
        let p = plan(&t, Options::default());
        check(&t, Options::default(), &p);
        assert_eq!((p.len(), p[0].reason), (1, Reason::Clicks { count: 2 }));
        assert!(plan(&track(0.1, &[(0.05, 300.0, 300.0)]), Options::default()).is_empty());
    }

    #[test]
    fn any_track_and_any_options_give_a_valid_plan() {
        // a small deterministic generator, so a failure repeats
        let mut state = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 11) as f64 / (1u64 << 53) as f64
        };
        for round in 0..400 {
            let seconds = 0.5 + next() * 90.0;
            let clicks: Vec<(f64, f64, f64)> =
                (0..(next() * 40.0) as usize).map(|_| (next() * seconds, next() * 2200.0 - 140.0, next() * 1300.0 - 110.0)).collect();
            let mut t = track(seconds, &clicks);
            t.clicks.sort_by_key(|c| c.t);
            let mut at = 0i64;
            t.samples = (0..(next() * 60.0) as usize)
                .map(|_| {
                    at += us(next() * 2.5);
                    (at.min(t.duration_us), next() * 1920.0, next() * 1080.0)
                })
                .collect();
            let o = Options {
                sensitivity: next() * 1.4 - 0.2,
                depth: next() * 8.0,
                hold: next() * 4.0,
                ease: next() * 2.0,
                easing: Easing::Smooth,
                cooldown: next() * 4.0,
                clicks: true,
                dwell: round % 2 == 0,
            };
            check(&t, o, &plan(&t, o));
        }
        let nan = Options { sensitivity: f64::NAN, depth: f64::INFINITY, hold: f64::NAN, ease: f64::NAN, cooldown: f64::NEG_INFINITY, ..Default::default() };
        let t = track(20.0, &[(4.0, f64::NAN, 3.0), (5.0, 100.0, 100.0)]);
        check(&t, nan, &plan(&t, nan));
    }

    #[test]
    fn a_zoom_by_hand_is_cut_to_the_clip() {
        let o = Options::default();
        let s = manual(us(5.0), 960.0, 540.0, (1920.0, 1080.0), us(20.0), o).unwrap();
        assert_eq!((s.start, s.stops[0].at, s.end), (us(4.4), us(5.0), us(7.2)));
        let s = manual(0, 0.0, 0.0, (1920.0, 1080.0), us(20.0), o).unwrap();
        assert_eq!((s.start, s.stops[0].at), (0, us(0.6)));
        let s = manual(us(19.5), 0.0, 0.0, (1920.0, 1080.0), us(20.0), o).unwrap();
        assert!(s.end == us(20.0) && s.stops[0].at <= s.end - s.ease);
        assert!(manual(us(20.0), 0.0, 0.0, (1920.0, 1080.0), us(20.0), Options { ease: 0.1, ..o }).is_none_or(|s| s.end <= us(20.0)));
        assert!(manual(0, 0.0, 0.0, (1920.0, 1080.0), 0, o).is_none());
    }
}
