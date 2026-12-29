//! Keeps one audio track of a recording in step with the recording clock.
//!
//! A microphone's own clock runs a little faster or slower than the system's; over an hour the
//! difference is audible. Each buffer says when it was captured on the system clock, so the
//! aligner knows where its samples belong and corrects the difference as it builds up, by
//! stretching a buffer by a sample or two. Real gaps (a pause, a device that stopped) are filled
//! with silence, so the sound after them is where it was heard.

const SECOND: i128 = 1_000_000_000;
/// Every track is written at this rate.
pub const RATE: u32 = 48_000;
/// A difference larger than this is a gap or an overlap, not drift (20 ms).
const JUMP: i64 = RATE as i64 / 50;
/// Drift is corrected once it is larger than this (1 ms).
const TOLERANCE: f64 = RATE as f64 / 1000.0;
/// At most one sample in this many is added or removed: 0.4 %, not audible as a change of pitch.
const MAX_STRETCH: usize = 256;

/// `t` nanoseconds in samples, rounded.
pub fn samples_at(t: i64) -> i64 {
    ((i128::from(t) * i128::from(RATE) * 2 + SECOND).div_euclid(2 * SECOND)) as i64
}

#[derive(Debug)]
pub struct Aligner {
    channels: usize,
    gain: f32,
    /// Samples per channel handed on so far: the position of the next one.
    written: i64,
    /// Smoothed difference between where samples belong and where they would go.
    drift: f64,
    /// The last sample frame handed on, for continuity while stretching.
    last: Vec<f32>,
    /// The next buffer goes to its exact place: the track has just begun, or silence was put in.
    exact: bool,
    /// Peak since it was last asked for.
    peak: f32,
    /// Samples of silence put in because nothing came.
    pub filled: i64,
    /// Samples added or removed against drift.
    pub corrected: i64,
}

impl Aligner {
    pub fn new(channels: u32, gain_db: f64) -> Self {
        let channels = channels.clamp(1, 2) as usize;
        let gain = if gain_db.is_finite() { 10f64.powf(gain_db.clamp(-60.0, 60.0) / 20.0) as f32 } else { 1.0 };
        Self { channels, gain, written: 0, drift: 0.0, last: vec![0.0; channels], exact: true, peak: 0.0, filled: 0, corrected: 0 }
    }
    pub fn channels(&self) -> usize {
        self.channels
    }
    pub fn written(&self) -> i64 {
        self.written
    }
    /// The highest level since the last call.
    pub fn take_peak(&mut self) -> f32 {
        std::mem::take(&mut self.peak)
    }

    /// `samples` (interleaved, `from` channels) as this track's channels, with its gain.
    pub fn convert(&mut self, samples: &[f32], from: usize) -> Vec<f32> {
        let from = from.max(1);
        let mut out = Vec::with_capacity(samples.len() / from * self.channels);
        for frame in samples.chunks_exact(from) {
            let clean = |i: usize| frame.get(i).copied().filter(|v| v.is_finite()).unwrap_or(0.0) * self.gain;
            if self.channels == 1 {
                // a stereo microphone is averaged; more channels are separate inputs: the first
                let v = if from == 2 { (clean(0) + clean(1)) / 2.0 } else { clean(0) };
                out.push(v.clamp(-1.0, 1.0));
            } else {
                let l = clean(0);
                out.push(l.clamp(-1.0, 1.0));
                out.push(if from == 1 { l } else { clean(1) }.clamp(-1.0, 1.0));
            }
        }
        self.peak = out.iter().fold(self.peak, |m, v| m.max(v.abs()));
        out
    }

    /// `samples` (this track's channels) captured at recording time `at`: what to append now.
    pub fn place(&mut self, at: i64, samples: &[f32]) -> Vec<f32> {
        let frames = (samples.len() / self.channels) as i64;
        if frames == 0 {
            return Vec::new();
        }
        let error = samples_at(at) - self.written;
        let jump = if std::mem::take(&mut self.exact) { 0 } else { JUMP };
        let mut out = Vec::new();
        let mut body = samples;
        if error > jump {
            out.resize(error as usize * self.channels, 0.0);
            self.written += error;
            self.filled += error;
            self.drift = 0.0;
        } else if error < -jump {
            // already filled with silence, or delivered twice
            let skip = (-error).min(frames) as usize * self.channels;
            body = samples.get(skip..).unwrap_or_default();
            self.drift = 0.0;
        } else {
            self.drift += (error as f64 - self.drift) * 0.05;
        }
        let n = body.len() / self.channels;
        if n == 0 {
            return out;
        }
        let room = (n / MAX_STRETCH) as f64;
        let change = if self.drift.abs() > TOLERANCE { self.drift.clamp(-room, room).trunc() as i64 } else { 0 };
        if change == 0 {
            out.extend_from_slice(body);
        } else {
            self.stretch(body, (n as i64 + change).max(1) as usize, &mut out);
            self.drift -= change as f64;
            self.corrected += change.abs();
        }
        let added = (n as i64 + change).max(1);
        self.written += added;
        if let Some(tail) = body.get(body.len() - self.channels..) {
            self.last.copy_from_slice(tail);
        }
        out
    }

    /// `body` resampled to `m` frames, joining the sample before it smoothly (Catmull-Rom).
    fn stretch(&self, body: &[f32], m: usize, out: &mut Vec<f32>) {
        let n = body.len() / self.channels;
        // positions run from just after the previous sample (−1) to the last one (n − 1)
        let step = n as f64 / m as f64;
        let at = |i: i64, c: usize| -> f32 {
            if i < 0 { self.last.get(c).copied().unwrap_or(0.0) } else { body.get(i.min(n as i64 - 1) as usize * self.channels + c).copied().unwrap_or(0.0) }
        };
        for k in 1..=m {
            let x = k as f64 * step - 1.0;
            let i = x.floor() as i64;
            let u = (x - i as f64) as f32;
            for c in 0..self.channels {
                let (p0, p1, p2, p3) = (at(i - 1, c), at(i, c), at(i + 1, c), at(i + 2, c));
                let v = p1 + 0.5 * u * (p2 - p0 + u * (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3 + u * (3.0 * (p1 - p2) + p3 - p0)));
                out.push(v.clamp(-1.0, 1.0));
            }
        }
    }

    /// Silence up to recording time `at`, when nothing was delivered for it.
    pub fn fill_to(&mut self, at: i64) -> usize {
        let missing = (samples_at(at) - self.written).max(0);
        self.written += missing;
        self.filled += missing;
        if missing > 0 {
            self.drift = 0.0;
            self.exact = true;
            self.last.fill(0.0);
        }
        missing as usize * self.channels
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: f64 = 1e9;

    #[test]
    fn a_device_in_step_passes_through_unchanged() {
        let mut a = Aligner::new(1, 0.0);
        let mut out = Vec::new();
        let input: Vec<f32> = (0..48_000).map(|i| ((i % 97) as f32 / 97.0) - 0.5).collect();
        for (k, c) in input.chunks(480).enumerate() {
            out.extend(a.place((k as f64 * 0.01 * S) as i64, c));
        }
        assert_eq!(out, input);
        assert_eq!((a.filled, a.corrected), (0, 0));
    }

    /// A 440 Hz tone from a device whose clock is `ppm` fast, for `seconds`: the output and the
    /// largest difference between where a buffer belonged and where it went.
    fn run(ppm: f64, seconds: f64, jitter: f64) -> (Vec<f32>, i64, Aligner) {
        let mut a = Aligner::new(1, 0.0);
        let real = 48_000.0 * (1.0 + ppm / 1e6);
        let (mut out, mut worst, mut sent) = (Vec::new(), 0i64, 0usize);
        while (sent as f64) < seconds * real {
            let chunk: Vec<f32> = (sent..sent + 512).map(|i| (0.5 * (2.0 * std::f64::consts::PI * 440.0 * i as f64 / real).sin()) as f32).collect();
            let wobble = if (sent / 512).is_multiple_of(2) { jitter } else { -jitter };
            let at = ((sent as f64 / real + wobble).max(0.0) * S) as i64;
            out.extend(a.place(at, &chunk));
            sent += 512;
            worst = worst.max((samples_at((sent as f64 / real * S) as i64) - a.written()).abs());
        }
        (out, worst, a)
    }

    #[test]
    fn drift_stays_under_two_milliseconds_without_clicks() {
        for ppm in [120.0, -120.0, 900.0, -900.0] {
            let (out, worst, a) = run(ppm, 120.0, 0.0002);
            assert!(worst < 96, "{ppm} ppm: {worst} samples off");
            // the first buffer came 0.2 ms late: ten samples of silence before it, and none after
            assert!(a.corrected > 0 && a.filled <= 10, "{} {}", a.corrected, a.filled);
            // the steepest step of a 440 Hz tone at half scale is 0.0288 a sample; a click is larger
            let step = out.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
            assert!(step < 0.032, "{ppm} ppm: a step of {step}");
        }
    }

    #[test]
    fn a_gap_becomes_silence_and_an_overlap_is_cut() {
        let mut a = Aligner::new(2, 0.0);
        assert_eq!(a.place(0, &[0.5; 960]).len(), 960);
        // 0.5 s missing
        let out = a.place((0.51 * S) as i64, &[0.25; 960]);
        assert_eq!(out.len(), 48_000 + 960);
        assert!(out[..48_000].iter().all(|v| *v == 0.0) && out[48_000] == 0.25);
        assert_eq!(a.written(), 24_960);
        // the first half of this one was heard already
        assert_eq!(a.fill_to((0.54 * S) as i64), 960 * 2);
        assert_eq!(a.place((0.53 * S) as i64, &[0.1; 2 * 960]).len(), 960);
        assert!(a.place(0, &[0.1; 960]).is_empty());
        assert_eq!(a.fill_to(0), 0);
    }

    #[test]
    fn channels_and_gain_are_converted_and_bad_samples_are_silent() {
        let mut m = Aligner::new(1, 6.0206);
        assert_eq!(m.convert(&[0.25, 0.75], 2), vec![1.0], "averaged, doubled");
        assert_eq!(m.convert(&[f32::NAN, 0.9], 1), vec![0.0, 1.0], "clipped, never above full scale");
        assert_eq!(m.convert(&[0.1, 9.0, 9.0, 9.0], 4).len(), 1);
        assert!(m.take_peak() == 1.0 && m.take_peak() == 0.0);
        let mut s = Aligner::new(2, 0.0);
        assert_eq!(s.convert(&[0.5, -0.5], 1), vec![0.5, 0.5, -0.5, -0.5]);
        assert_eq!(s.convert(&[], 0), Vec::<f32>::new());
        assert_eq!(Aligner::new(9, f64::NAN).channels(), 2);
    }
}
