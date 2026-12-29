//! Recording time: the source's monotonic clock without the pauses.
//!
//! Everything a source delivers (pictures, sound, pointer readings) carries a time of one
//! monotonic clock in nanoseconds. [`RecordingClock`] says where such a time falls in the
//! recording, so a buffer that arrives late, after a pause was asked for, is still placed by when
//! it was captured.

/// A stretch that was recorded: from `start` to `end` on the source clock.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Span {
    start: i64,
    /// `None` while it is still being recorded.
    end: Option<i64>,
    /// Recording time at `start`.
    at: i64,
}

#[derive(Clone, Debug, Default)]
pub struct RecordingClock {
    spans: Vec<Span>,
}

impl RecordingClock {
    /// Recording starts, or goes on after a pause, at source time `t`.
    pub fn resume(&mut self, t: i64) {
        let Some(last) = self.spans.last() else {
            self.spans.push(Span { start: t, end: None, at: 0 });
            return;
        };
        if let Some(end) = last.end {
            let at = last.at + (end - last.start);
            self.spans.push(Span { start: t.max(end), end: None, at });
        }
    }

    /// Recording stops, for now or for good, at source time `t`.
    pub fn pause(&mut self, t: i64) {
        if let Some(last) = self.spans.last_mut()
            && last.end.is_none()
        {
            last.end = Some(t.max(last.start));
        }
    }

    pub fn started(&self) -> bool {
        !self.spans.is_empty()
    }
    #[cfg(test)]
    pub fn running(&self) -> bool {
        self.spans.last().is_some_and(|s| s.end.is_none())
    }

    /// The recording time of source time `t`; `None` before the start and during a pause.
    pub fn map(&self, t: i64) -> Option<i64> {
        // the latest spans are asked about most
        self.spans.iter().rev().find(|s| t >= s.start).filter(|s| s.end.is_none_or(|e| t < e)).map(|s| s.at + (t - s.start))
    }

    /// How much was recorded up to source time `t`.
    pub fn recorded_until(&self, t: i64) -> i64 {
        self.spans.iter().rev().find(|s| t >= s.start).map_or(0, |s| s.at + (s.end.map_or(t, |e| e.min(t)) - s.start))
    }

    /// The parts of source time `from..to` that were recorded: (source start, source end,
    /// recording time of the start).
    pub fn slices(&self, from: i64, to: i64) -> impl Iterator<Item = (i64, i64, i64)> + '_ {
        // only the last spans can overlap a buffer that has just arrived
        let first = self.spans.partition_point(|s| s.end.is_some_and(|e| e <= from));
        self.spans.get(first..).unwrap_or_default().iter().filter_map(move |s| {
            let (a, b) = (from.max(s.start), s.end.map_or(to, |e| e.min(to)));
            (a < b).then(|| (a, b, s.at + (a - s.start)))
        })
    }
}

/// Places pictures on a constant frame rate grid. The source delivers a picture when something
/// changed; the recording has one every `1 / fps`, repeating the last.
#[derive(Clone, Debug)]
pub struct Pacer {
    fps: i64,
    /// The first grid position without a picture.
    next: i64,
}

const SECOND: i64 = 1_000_000_000;

impl Pacer {
    pub fn new(fps: u32) -> Self {
        Self { fps: i64::from(fps.max(1)), next: 0 }
    }
    /// Pictures placed so far.
    pub fn next(&self) -> i64 {
        self.next
    }
    /// The grid position nearest to recording time `t`.
    pub fn slot(&self, t: i64) -> i64 {
        ((i128::from(t) * i128::from(self.fps) * 2 + i128::from(SECOND)).div_euclid(2 * i128::from(SECOND))) as i64
    }
    /// Pictures in a recording of `t`: rounded, at least one.
    pub fn count(&self, t: i64) -> i64 {
        self.slot(t).max(1)
    }
    pub fn advance(&mut self) {
        self.next += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: i64 = 1_000_000;

    #[test]
    fn pauses_are_cut_out_and_late_buffers_keep_their_place() {
        let mut c = RecordingClock::default();
        assert!(!c.started());
        assert_eq!((c.map(5), c.recorded_until(5)), (None, 0));
        c.resume(1_000 * MS);
        c.pause(3_000 * MS);
        assert!(!c.running());
        c.resume(10_000 * MS);
        assert_eq!(c.map(999 * MS), None);
        assert_eq!(c.map(2_500 * MS), Some(1_500 * MS), "captured before the pause, delivered after it");
        assert_eq!(c.map(5_000 * MS), None);
        assert_eq!(c.map(10_500 * MS), Some(2_500 * MS));
        assert_eq!(c.recorded_until(5_000 * MS), 2_000 * MS);
        assert_eq!(c.recorded_until(11_000 * MS), 3_000 * MS);
        c.pause(11_000 * MS);
        assert_eq!(c.recorded_until(99_000 * MS), 3_000 * MS);
    }

    #[test]
    fn a_buffer_across_a_pause_is_split() {
        let mut c = RecordingClock::default();
        c.resume(0);
        c.pause(100);
        c.resume(150);
        let v: Vec<_> = c.slices(-20, 200).collect();
        assert_eq!(v, vec![(0, 100, 0), (150, 200, 100)]);
        assert_eq!(c.slices(100, 150).count(), 0);
        assert_eq!(c.slices(110, 160).collect::<Vec<_>>(), vec![(150, 160, 100)]);
    }

    #[test]
    fn odd_calls_do_not_run_time_backwards() {
        let mut c = RecordingClock::default();
        c.pause(50);
        assert!(!c.started());
        c.resume(100);
        c.resume(120);
        c.pause(90);
        assert_eq!(c.recorded_until(500), 0);
        c.pause(200);
        c.resume(10);
        assert!(c.running());
        assert_eq!(c.map(150), Some(50), "resumed no earlier than the pause");
    }

    #[test]
    fn pictures_fall_on_the_nearest_grid_position() {
        let p = Pacer::new(30);
        assert_eq!(p.slot(0), 0);
        assert_eq!(p.slot(33 * MS), 1);
        assert_eq!(p.slot(16 * MS), 0);
        assert_eq!(p.slot(17 * MS), 1);
        assert_eq!(p.count(10_000 * MS), 300);
        assert_eq!(p.count(0), 1);
        // ten hours in there is still no drift
        assert_eq!(Pacer::new(60).slot(36_000 * SECOND), 2_160_000);
    }
}
