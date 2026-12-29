//! The pointer track of a screen recording: where the pointer was and when a mouse button went
//! down, in the recording's own clock and pixels.
//!
//! It is written only when the user switched it on, only while a recording runs, and holds no
//! keystrokes, no window names and nothing outside the recorded rectangle. It is a small JSON file
//! beside the recording (`Name.mov` → `Name.pointer.json`), so it can be looked at or deleted:
//!
//! ```json
//! {"format":"screen-recording-pointer-track","version":1,"width":1920,"height":1080,
//!  "durationUs":5000000,"complete":true,"pointerInPicture":true,
//!  "samples":[[0,960.0,540.0]],
//!  "clicks":[{"t":1200000,"x":300.0,"y":200.0,"button":"left","up":1280000}]}
//! ```
//!
//! Times are microseconds from the first frame, without paused time. Positions are pixels of the
//! recorded picture (origin top left). Between two samples the pointer moved straight.

use serde::{Deserialize, Serialize};

pub const FORMAT: &str = "screen-recording-pointer-track";
pub const VERSION: u32 = 1;
/// The largest track file read back (about ten hours of constant movement).
pub const MAX_BYTES: u64 = 96 << 20;
const MAX_SAMPLES: usize = 4_000_000;
const MAX_CLICKS: usize = 1_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Button {
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Click {
    /// Press, microseconds from the first frame.
    pub t: i64,
    pub x: f64,
    pub y: f64,
    pub button: Button,
    /// Release (absent when it was not seen).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub up: Option<i64>,
}

/// A pointer position: (microseconds, x, y).
pub type Sample = (i64, f64, f64);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClickTrack {
    pub format: String,
    pub version: u32,
    pub width: u32,
    pub height: u32,
    #[serde(default)]
    pub duration_us: i64,
    /// False in a file saved while the recording was still running (after a crash it may end early).
    #[serde(default)]
    pub complete: bool,
    /// The pointer is drawn in the recorded picture.
    #[serde(default)]
    pub pointer_in_picture: bool,
    #[serde(default)]
    pub samples: Vec<Sample>,
    #[serde(default)]
    pub clicks: Vec<Click>,
}

impl ClickTrack {
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            format: FORMAT.into(),
            version: VERSION,
            width,
            height,
            duration_us: 0,
            complete: false,
            pointer_in_picture: true,
            samples: Vec::new(),
            clicks: Vec::new(),
        }
    }

    pub fn to_json(&self) -> Vec<u8> {
        serde_json::to_vec(self).unwrap_or_default()
    }

    /// Read a track file. Unknown versions and damaged files are refused with a reason; positions
    /// that are not numbers and times that run backwards are left out.
    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() as u64 > MAX_BYTES {
            return Err("the pointer track file is too large".into());
        }
        let mut t: ClickTrack = serde_json::from_slice(bytes).map_err(|e| format!("not a pointer track: {e}"))?;
        if t.format != FORMAT {
            return Err("not a pointer track".into());
        }
        if t.version == 0 || t.version > VERSION {
            return Err(format!("pointer track version {} was made by a newer version of the app", t.version));
        }
        if t.width == 0 || t.height == 0 || t.width > super::geometry::MAX_SIDE || t.height > super::geometry::MAX_SIDE {
            return Err("the pointer track names no usable picture size".into());
        }
        if t.samples.len() > MAX_SAMPLES || t.clicks.len() > MAX_CLICKS {
            return Err("the pointer track has too many entries".into());
        }
        let ok = |t: i64, x: f64, y: f64| t >= 0 && x.is_finite() && y.is_finite();
        let mut last = i64::MIN;
        t.samples.retain(|&(at, x, y)| {
            let keep = ok(at, x, y) && at >= last;
            if keep {
                last = at;
            }
            keep
        });
        t.clicks.retain(|c| ok(c.t, c.x, c.y));
        t.clicks.sort_by_key(|c| c.t);
        t.duration_us = t.duration_us.max(0);
        Ok(t)
    }

    /// The part of the track from `from` to `to`, its times counted from `from`: what a trimmed clip
    /// shows of its recording.
    pub fn window(&self, from: i64, to: i64) -> Self {
        let from = from.max(0);
        let to = to.clamp(from, self.duration_us.max(from));
        let mut samples: Vec<Sample> = self.position_at(from).map(|(x, y)| (0, x, y)).into_iter().collect();
        samples.extend(self.samples.iter().filter(|s| s.0 > from && s.0 <= to).map(|s| (s.0 - from, s.1, s.2)));
        let clicks = self.clicks.iter().filter(|c| c.t >= from && c.t < to).map(|c| Click { t: c.t - from, up: c.up.map(|u| u - from), ..*c }).collect();
        Self { format: self.format.clone(), duration_us: to - from, samples, clicks, ..*self }
    }

    /// Where the pointer was at `t` (straight between samples); `None` without samples.
    pub fn position_at(&self, t: i64) -> Option<(f64, f64)> {
        let i = self.samples.partition_point(|s| s.0 <= t);
        let after = self.samples.get(i);
        let Some(&(t0, x0, y0)) = i.checked_sub(1).and_then(|j| self.samples.get(j)) else {
            return after.map(|s| (s.1, s.2));
        };
        let Some(&(t1, x1, y1)) = after else { return Some((x0, y0)) };
        let u = (t - t0) as f64 / (t1 - t0).max(1) as f64;
        Some((x0 + (x1 - x0) * u, y0 + (y1 - y0) * u))
    }
}

/// `Name.mov` → `Name.pointer.json`, beside the recording.
pub fn sidecar_path(movie: &str) -> String {
    let p = std::path::Path::new(movie);
    p.with_extension("pointer.json").to_string_lossy().into_owned()
}

/// One reading of the pointer, in recording time and pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Reading {
    pub t: i64,
    pub x: f64,
    pub y: f64,
    /// Inside the recorded rectangle.
    pub inside: bool,
    pub left: bool,
    pub right: bool,
    /// Presses of each button the system has counted so far, so a tap shorter than the time
    /// between two readings is not missed.
    pub left_presses: u32,
    pub right_presses: u32,
}

/// Turns pointer readings into a [`ClickTrack`].
#[derive(Debug)]
pub struct Builder {
    pub track: ClickTrack,
    last: Option<Reading>,
    /// The time of the last kept sample.
    kept: i64,
    /// Index into `track.clicks` of the press still held: left, right.
    held: [Option<usize>; 2],
}

/// Pointer moves shorter than this (recording pixels) are not kept.
const MIN_MOVE: f64 = 0.75;
/// At most one kept sample in this time (60 Hz).
const MIN_STEP: i64 = 16_000;

impl Builder {
    pub fn new(width: u32, height: u32, pointer_in_picture: bool) -> Self {
        let track = ClickTrack { pointer_in_picture, ..ClickTrack::new(width, height) };
        Self { track, last: None, kept: i64::MIN, held: [None; 2] }
    }

    /// Forget what the pointer was doing: readings resume after a pause, and a button held or a
    /// press counted meanwhile is not part of the recording.
    pub fn interrupt(&mut self) {
        self.last = None;
        self.held = [None; 2];
    }

    pub fn push(&mut self, r: Reading) {
        if !r.x.is_finite() || !r.y.is_finite() || r.t < 0 || self.last.is_some_and(|l| r.t < l.t) {
            return;
        }
        self.sample(&r);
        if let Some(last) = self.last {
            self.button(&r, Button::Left, (last.left, r.left), (last.left_presses, r.left_presses));
            self.button(&r, Button::Right, (last.right, r.right), (last.right_presses, r.right_presses));
        }
        self.last = Some(r);
        self.track.duration_us = self.track.duration_us.max(r.t);
    }

    fn sample(&mut self, r: &Reading) {
        if !r.inside || self.track.samples.len() >= MAX_SAMPLES {
            return;
        }
        let kept = self.track.samples.last().copied();
        let moved = kept.is_none_or(|(_, x, y)| (x - r.x).hypot(y - r.y) >= MIN_MOVE);
        if !moved || (kept.is_some() && r.t.saturating_sub(self.kept) < MIN_STEP) {
            return;
        }
        // the pointer rested since the last kept sample: say until when, or it would seem to have
        // crept here all that time
        if let (Some((t, x, y)), Some(last)) = (kept, self.last)
            && last.inside
            && last.t.saturating_sub(t) > 3 * MIN_STEP
        {
            self.track.samples.push((last.t, x, y));
        }
        self.track.samples.push((r.t, round(r.x), round(r.y)));
        self.kept = r.t;
    }

    fn button(&mut self, r: &Reading, button: Button, (was, is): (bool, bool), (before, now): (u32, u32)) {
        let slot = usize::from(button == Button::Right);
        let presses = now.wrapping_sub(before);
        let pressed = (is && !was) || (presses > 0 && presses < 100);
        // a release is seen before a new press of the same button is recorded
        if (!is || pressed)
            && let Some(i) = self.held.get_mut(slot).and_then(Option::take)
            && let Some(c) = self.track.clicks.get_mut(i)
        {
            c.up = Some(r.t);
        }
        if pressed && r.inside && self.track.clicks.len() < MAX_CLICKS {
            self.track.clicks.push(Click { t: r.t, x: round(r.x), y: round(r.y), button, up: (!is).then_some(r.t) });
            if is && let Some(h) = self.held.get_mut(slot) {
                *h = Some(self.track.clicks.len() - 1);
            }
        }
    }

    /// Drop presses at or after `t`: the click on the recorder's own Pause or Stop button.
    pub fn drop_clicks_from(&mut self, t: i64) {
        self.track.clicks.retain(|c| c.t < t);
        self.held = [None; 2];
    }

    /// The finished track of a recording of `duration_us`.
    pub fn finish(mut self, duration_us: i64) -> ClickTrack {
        let end = duration_us.max(0);
        self.track.samples.retain(|s| s.0 <= end);
        self.track.clicks.retain(|c| c.t < end);
        self.track.duration_us = end;
        self.track.complete = true;
        self.track
    }
}

/// A tenth of a pixel is finer than any use of the track, and keeps the file small.
fn round(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(t: i64, x: f64, y: f64) -> Reading {
        Reading { t, x, y, inside: true, left: false, right: false, left_presses: 0, right_presses: 0 }
    }

    #[test]
    fn a_press_and_release_make_one_click() {
        let mut b = Builder::new(100, 100, true);
        b.push(at(0, 10.0, 10.0));
        b.push(Reading { left: true, left_presses: 1, ..at(8_000, 10.0, 10.0) });
        b.push(Reading { left: true, left_presses: 1, ..at(16_000, 11.0, 10.0) });
        b.push(Reading { left_presses: 1, ..at(24_000, 12.0, 10.0) });
        let t = b.finish(50_000);
        assert_eq!(t.clicks, vec![Click { t: 8_000, x: 10.0, y: 10.0, button: Button::Left, up: Some(24_000) }]);
        assert!(t.complete);
    }

    #[test]
    fn a_tap_between_two_readings_is_counted_and_a_press_outside_is_not() {
        let mut b = Builder::new(100, 100, true);
        b.push(at(0, 10.0, 10.0));
        b.push(Reading { left_presses: 1, ..at(8_000, 10.0, 10.0) });
        assert_eq!(b.track.clicks.len(), 1);
        assert_eq!(b.track.clicks[0].up, Some(8_000));
        b.push(Reading { left_presses: 1, right: true, right_presses: 1, inside: false, ..at(16_000, 400.0, 10.0) });
        assert_eq!(b.track.clicks.len(), 1, "outside the recorded rectangle");
        // a counter that wrapped or was reset is not a burst of clicks
        b.push(Reading { left_presses: 0, right_presses: 1, ..at(24_000, 10.0, 10.0) });
        assert_eq!(b.track.clicks.len(), 1);
    }

    #[test]
    fn a_button_held_when_recording_starts_or_resumes_is_not_a_click() {
        let mut b = Builder::new(100, 100, true);
        b.push(Reading { left: true, left_presses: 7, ..at(0, 10.0, 10.0) });
        b.push(Reading { left: true, left_presses: 7, ..at(8_000, 10.0, 10.0) });
        b.interrupt();
        b.push(Reading { left: true, left_presses: 9, ..at(9_000, 10.0, 10.0) });
        assert!(b.track.clicks.is_empty());
    }

    #[test]
    fn a_resting_pointer_takes_two_samples_and_keeps_its_place() {
        let mut b = Builder::new(1000, 1000, true);
        for i in 0..500 {
            b.push(at(i * 8_000, 100.0, 100.0));
        }
        b.push(at(4_000_000, 200.0, 100.0));
        assert_eq!(b.track.samples.len(), 3, "{:?}", b.track.samples);
        let p = b.track.position_at(3_900_000).unwrap();
        assert!((p.0 - 100.0).abs() < 1e-9, "it rested until it moved: {p:?}");
        assert_eq!(b.track.position_at(9_000_000), Some((200.0, 100.0)));
        assert_eq!(ClickTrack::new(2, 2).position_at(0), None);
    }

    #[test]
    fn the_click_that_stops_the_recording_is_dropped() {
        let mut b = Builder::new(100, 100, true);
        b.push(at(0, 1.0, 1.0));
        b.push(Reading { left: true, left_presses: 1, ..at(100_000, 1.0, 1.0) });
        b.push(Reading { left_presses: 1, ..at(150_000, 1.0, 1.0) });
        b.push(Reading { left: true, left_presses: 2, ..at(900_000, 50.0, 1.0) });
        b.drop_clicks_from(500_000);
        assert_eq!(b.finish(1_000_000).clicks.len(), 1);
    }

    #[test]
    fn the_file_reads_back_and_damage_is_refused_or_cleaned() {
        let mut t = ClickTrack::new(1920, 1080);
        t.samples = vec![(0, 1.0, 2.0), (20_000, 3.0, 4.0)];
        t.clicks = vec![Click { t: 5, x: 1.0, y: 1.0, button: Button::Right, up: None }];
        assert_eq!(ClickTrack::parse(&t.to_json()).unwrap(), t);
        assert!(ClickTrack::parse(b"{}").is_err());
        assert!(ClickTrack::parse(b"").is_err());
        assert!(ClickTrack::parse(br#"{"format":"other","version":1,"width":1,"height":1}"#).is_err());
        let newer = serde_json::to_vec(&ClickTrack { version: 2, ..t.clone() }).unwrap();
        assert!(ClickTrack::parse(&newer).unwrap_err().contains("newer"));
        assert!(ClickTrack::parse(&ClickTrack { width: 0, ..t.clone() }.to_json()).is_err());
        let messy = ClickTrack { samples: vec![(50, 1.0, 1.0), (10, 2.0, 2.0), (-5, 0.0, 0.0), (60, 1.0, 1.0)], ..t };
        assert_eq!(ClickTrack::parse(&messy.to_json()).unwrap().samples, vec![(50, 1.0, 1.0), (60, 1.0, 1.0)]);
    }

    #[test]
    fn a_window_holds_only_what_it_shows() {
        let click = |t| Click { t, x: 1.0, y: 1.0, button: Button::Left, up: Some(t + 5) };
        let mut t = ClickTrack::new(100, 100);
        (t.duration_us, t.samples, t.clicks) = (1000, vec![(0, 0.0, 0.0), (400, 40.0, 0.0), (900, 90.0, 0.0)], vec![click(100), click(300), click(800)]);
        let w = t.window(200, 700);
        assert_eq!((w.duration_us, w.width), (500, 100));
        assert_eq!(w.samples, vec![(0, 20.0, 0.0), (200, 40.0, 0.0)], "the pointer starts where it was");
        assert_eq!(w.clicks, vec![Click { t: 100, up: Some(105), ..click(0) }]);
        assert_eq!(t.window(-50, 9000).clicks.len(), 3);
        assert_eq!(t.window(2000, 1000).clicks.len(), 0);
    }

    #[test]
    fn the_sidecar_is_beside_the_movie() {
        assert_eq!(sidecar_path("/a/b/Screen Recording 1.mov"), "/a/b/Screen Recording 1.pointer.json");
    }
}
