//! Color Grading ▸ Basic Correction ▸ **Auto** (`lumetri.auto`): sets the ordinary Basic Correction
//! sliders from the picture, so everything it did shows in the panel and can be changed there.
//!
//! No learned model. For every clip:
//!
//! 1. A few frames spread over the clip are rendered in the sequence's working space, as Color
//!    Grading receives them: the effects before it are in, Color Grading itself and what follows it
//!    are not. Black bars are cut off, and black or single-colour frames are left out.
//! 2. **White balance**: a wrong white balance multiplies every pixel by the same three gains, so
//!    the greys of a scene keep one chromaticity from dark to light. The estimate is the
//!    chromaticity near neutral which the widest range of brightness shares; how wide that range is
//!    says how much to trust it. A sunset has no such colour (its hue changes with brightness), so
//!    it keeps its look. Strong casts are only partly removed.
//! 3. **Light**: exposure moves a too dark or too bright middle to the edge of the usual range, not
//!    to a fixed grey; whites and blacks open a picture that uses only part of the range, and
//!    contrast, shadows, highlights and saturation do the rest. Every step has a dead zone, so a
//!    picture that is fine is left alone.
//! 4. The result runs through the real Color Grading on the same pixels. While more of them reach
//!    the ends of the range than did in the source, the sliders are drawn back.
//!
//! `amount` (0…100) scales all of it.

use std::sync::{Arc, Mutex};

use filmcraft_color::GradeSpace;
use filmcraft_project::{ClipId, EffectInstance, ItemId, Param, ParamValue, TrackKind};
use filmcraft_render::Image;
use filmcraft_render::color_match::oklab;
use filmcraft_render::effects::{FxCtx, apply};
use filmcraft_time::Tick;
use serde_json::{Value, json};

use crate::commands::{CommandSpec, bad, bool_p, clip_p, clips_p, f64_p, has_seq};
use crate::{EngineError, Result, Session};

const CMD: &str = "lumetri.auto";
/// Frames looked at in one clip.
const FRAMES: i64 = 9;
/// Clips one command corrects at most.
const MAX_CLIPS: usize = 500;
/// Longest side of the frames looked at.
const ANALYSIS_SIDE: f32 = 640.0;
/// Pixels taken from one frame.
const PIXELS: usize = 20_000;
/// A signal this close to an end counts as clipped (half an 8-bit step).
const CLIP_HIGH: f32 = 0.998;
const CLIP_LOW: f32 = 0.002;

pub(crate) fn commands() -> Vec<CommandSpec> {
    vec![CommandSpec {
        id: CMD,
        label: "Automatic Color",
        menu: &["Clip", "Video Options"],
        shortcut: None,
        params: r#"{"clip":id?,"clips":[id]?,"amount":0..100=100,"wait":bool?} (waits for one clip, runs several in a job)"#,
        enabled: has_video,
        run,
        journal: true,
        named: crate::commands::NamedKeys::NONE,
    }]
}

fn has_video(s: &Session) -> std::result::Result<(), String> {
    has_seq(s)?;
    let q = s.active_sequence().ok_or("no sequence is open")?;
    let any = s.state.selection.iter().any(|c| q.find_item(*c).is_some_and(|(t, _)| q.track(t).is_some_and(|t| t.kind == TrackKind::Video)));
    if any { Ok(()) } else { Err("select a video clip in the timeline".into()) }
}

/// The sliders Auto sets, in the panel's units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Basic {
    pub temperature: f32,
    pub tint: f32,
    pub exposure: f32,
    pub contrast: f32,
    pub highlights: f32,
    pub shadows: f32,
    pub whites: f32,
    pub blacks: f32,
    pub saturation: f32,
}

impl Basic {
    pub const NEUTRAL: Basic =
        Basic { temperature: 0.0, tint: 0.0, exposure: 0.0, contrast: 0.0, highlights: 0.0, shadows: 0.0, whites: 0.0, blacks: 0.0, saturation: 100.0 };

    pub fn params(&self) -> [(&'static str, f32); 9] {
        [
            ("temperature", self.temperature),
            ("tint", self.tint),
            ("exposure", self.exposure),
            ("contrast", self.contrast),
            ("highlights", self.highlights),
            ("shadows", self.shadows),
            ("whites", self.whites),
            ("blacks", self.blacks),
            ("saturation", self.saturation),
        ]
    }

    /// The light sliders and saturation drawn towards neutral by `k` (1 = unchanged).
    fn scale_light(&mut self, k: f32) {
        for v in [&mut self.exposure, &mut self.contrast, &mut self.highlights, &mut self.shadows, &mut self.whites, &mut self.blacks] {
            *v *= k;
        }
        self.saturation = 100.0 + (self.saturation - 100.0) * k;
    }

    fn scale(&mut self, k: f32) {
        self.temperature *= k;
        self.tint *= k;
        self.scale_light(k);
    }

    /// Slider steps, and nothing for a change too small to see.
    fn rounded(mut self) -> Self {
        let tidy = |v: f32, least: f32, step: f32| if v.abs() < least { 0.0 } else { (v / step).round() * step };
        for v in [&mut self.temperature, &mut self.tint, &mut self.contrast, &mut self.highlights, &mut self.shadows, &mut self.whites, &mut self.blacks] {
            *v = tidy(*v, 1.0, 0.1);
        }
        self.exposure = tidy(self.exposure, 0.04, 0.01);
        self.saturation = 100.0 + tidy(self.saturation - 100.0, 1.0, 0.1);
        self
    }
}

/// Pixels of a clip's frames, and how many frames they came from.
#[derive(Clone, Debug, Default)]
pub struct Samples {
    /// Linear working-space colour.
    px: Vec<[f32; 3]>,
    pub used: usize,
    pub skipped: usize,
}

/// What is known about one correction.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Correction {
    pub basic: Basic,
    /// How sure the white balance is (0…1).
    pub balance_confidence: f32,
}

fn luma(v: [f32; 3]) -> f32 {
    0.2126 * v[0] + 0.7152 * v[1] + 0.0722 * v[2]
}

fn smoothstep(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// The value below which `q` of `sorted` lies.
fn quantile(sorted: &[f32], q: f32) -> f32 {
    match sorted.len() {
        0 => 0.0,
        n => sorted[((n - 1) as f32 * q).round() as usize],
    }
}

fn sorted(it: impl Iterator<Item = f32>) -> Vec<f32> {
    let mut v: Vec<f32> = it.filter(|x| x.is_finite()).collect();
    v.sort_by(f32::total_cmp);
    v
}

/// The part of a frame inside its black bars: (x0, y0, x1, y1).
fn inside_bars(img: &Image, gs: &GradeSpace) -> (usize, usize, usize, usize) {
    // bars are black (or transparent) from edge to edge; video noise and studio black stay under this
    const BLACK: f32 = 0.04;
    let dark = |x: usize, y: usize| {
        let p = img.get(x, y);
        p[3] <= 1e-3 || gs.encode(Image::unpremul(p)).iter().all(|v| *v <= BLACK)
    };
    let row = |y: usize| (0..img.w).all(|x| dark(x, y));
    let y0 = (0..img.h).find(|y| !row(*y)).unwrap_or(img.h);
    let y1 = (y0..img.h).rev().find(|y| !row(*y)).map_or(y0, |y| y + 1);
    let col = |x: usize| (y0..y1).all(|y| dark(x, y));
    let x0 = (0..img.w).find(|x| !col(*x)).unwrap_or(img.w);
    let x1 = (x0..img.w).rev().find(|x| !col(*x)).map_or(x0, |x| x + 1);
    (x0, y0, x1, y1)
}

impl Samples {
    /// Add a frame's pixels unless it is black or a single colour. Black bars are left out.
    pub fn push(&mut self, img: &Image, gs: &GradeSpace) {
        let (x0, y0, x1, y1) = inside_bars(img, gs);
        let area = (x1 - x0) * (y1 - y0);
        let step = ((area as f32 / PIXELS as f32).sqrt().ceil() as usize).max(1);
        let mut px = Vec::new();
        for y in (y0..y1).step_by(step) {
            for x in (x0..x1).step_by(step) {
                let p = img.get(x, y);
                if p[3] > 0.5 && p.iter().all(|v| v.is_finite()) {
                    px.push(Image::unpremul(p).map(|v| v.max(0.0)));
                }
            }
        }
        if px.len() < 16 || flat(&px, gs) {
            self.skipped += 1;
            return;
        }
        self.px.extend(px);
        self.used += 1;
    }
}

/// Near-black frames and frames of one colour say nothing about light or white balance.
fn flat(px: &[[f32; 3]], gs: &GradeSpace) -> bool {
    let enc: Vec<[f32; 3]> = px.iter().map(|c| gs.encode(*c)).collect();
    let ch: [Vec<f32>; 3] = std::array::from_fn(|k| sorted(enc.iter().map(|c| c[k])));
    let black = ch.iter().all(|c| quantile(c, 0.98) < 0.06);
    black || ch.iter().all(|c| quantile(c, 0.98) - quantile(c, 0.02) < 0.04)
}

/// The chromaticity of the scene's greys as (ln r/g, ln b/g), and how far to trust it (0…1).
fn grey_chroma(px: &[[f32; 3]], gs: &GradeSpace) -> ([f32; 2], f32) {
    const BINS: usize = 8;
    struct P {
        c: [f32; 2],
        bin: usize,
        l: f32,
    }
    let pts: Vec<P> = px
        .iter()
        .filter_map(|c| {
            let e = gs.encode(*c);
            let l = luma(e);
            // clipped channels and near-black noise carry no usable ratio
            if l < 0.06 || e.iter().any(|v| *v > 0.985 && !gs.is_hdr() || *v < 0.02) {
                return None;
            }
            Some(P { c: [(c[0] / c[1]).ln(), (c[2] / c[1]).ln()], bin: ((l * BINS as f32) as usize).min(BINS - 1), l })
        })
        .collect();
    if pts.len() < 32 {
        return ([0.0; 2], 0.0);
    }
    let mut bins = [0f32; BINS];
    for p in &pts {
        bins[p.bin] += 1.0;
    }
    let least = pts.len() as f32 * 0.01;
    let filled = bins.iter().filter(|n| **n >= least).count();
    if filled < 2 {
        return ([0.0; 2], 0.0);
    }
    let near = |a: [f32; 2], b: [f32; 2], r: f32| (-((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)) / (2.0 * r * r)).exp();
    // each brightness counts the same, however much of the picture it fills
    let climb = |mut c: [f32; 2]| {
        for _ in 0..24 {
            let (mut sum, mut w) = ([0f32; 2], 0f32);
            for p in pts.iter().filter(|p| bins[p.bin] >= least) {
                let k = near(p.c, c, 0.09) / bins[p.bin];
                sum = [sum[0] + k * p.c[0], sum[1] + k * p.c[1]];
                w += k;
            }
            if w <= 0.0 {
                break;
            }
            let n = [sum[0] / w, sum[1] / w];
            let moved = (n[0] - c[0]).abs() + (n[1] - c[1]).abs();
            c = n;
            if moved < 1e-4 {
                break;
            }
        }
        c
    };
    // the share of the brightness range in which a fair part of the pixels has this chromaticity
    let support = |c: [f32; 2]| {
        let mut hit = [0f32; BINS];
        for p in &pts {
            hit[p.bin] += near(p.c, c, 0.07);
        }
        let s: f32 = (0..BINS).filter(|b| bins[*b] >= least).map(|b| (hit[b] / bins[b] / 0.25).min(1.0)).sum();
        // two or three bins of one brightness are weak evidence however well they agree
        s / filled as f32 * (filled as f32 / 4.0).min(1.0)
    };
    // light sources run from orange to blue; green and magenta ones are rare
    let likely = |c: [f32; 2]| {
        let (warm, green) = ((c[0] - c[1]) / 2.0, (c[0] + c[1]) / 2.0);
        (-(warm / 0.55).powi(2) / 2.0 - (green / 0.35).powi(2) / 2.0).exp()
    };
    let median = |k: usize, from: f32| {
        let v = sorted(pts.iter().filter(|p| p.l >= from).map(|p| p.c[k]));
        quantile(&v, 0.5)
    };
    let lights = quantile(&sorted(pts.iter().map(|p| p.l)), 0.95);
    let mut starts = vec![[0.0, 0.0], [median(0, 0.0), median(1, 0.0)], [median(0, lights), median(1, lights)]];
    // and a coarse ring of the usual light sources
    for w in [-0.45f32, -0.3, -0.15, 0.15, 0.3, 0.45] {
        starts.push([w, -w]);
    }
    let mut best = ([0.0; 2], 0.0f32, 0.0f32);
    for s in starts {
        let c = climb(s);
        let sup = support(c);
        let score = sup * likely(c);
        if score > best.2 {
            best = (c, sup, score);
        }
    }
    (best.0, smoothstep(0.35, 0.75, best.1))
}

/// Temperature and Tint that turn chromaticity `c` (ln r/g, ln b/g) grey: the slider gains are
/// 1 ± 0.35 temperature on red and blue and 1 − 0.3 tint on green.
fn balance(c: [f32; 2]) -> (f32, f32) {
    let ratio = (c[1] - c[0]).exp(); // red gain over blue gain
    let t = ((ratio - 1.0) / (0.35 * (ratio + 1.0))).clamp(-1.0, 1.0);
    let (r, b) = ((1.0 + 0.35 * t) * c[0].exp(), (1.0 - 0.35 * t) * c[1].exp());
    let tint = ((1.0 - (r * b).sqrt()) / 0.3).clamp(-1.0, 1.0);
    (t * 100.0, tint * 100.0)
}

/// Color Grading with only `b` set, run on `px` by the renderer's own code.
struct Grader {
    base: EffectInstance,
    img: Image,
    working: filmcraft_color::WorkingSpace,
    project: Option<Arc<filmcraft_project::Project>>,
    gs: GradeSpace,
}

impl Grader {
    /// The graded pixels as signals.
    fn run(&self, b: &Basic) -> Vec<[f32; 3]> {
        let mut e = self.base.clone();
        write(&mut e, b);
        let mut img = self.img.clone();
        let cx = FxCtx {
            t: Tick::ZERO,
            px_scale: 1.0,
            mask_scale: 1.0,
            seconds: 0.0,
            timecode: "",
            clip_name: "",
            project: self.project.as_deref(),
            env: None,
            frame_rate: 24.0,
            working: self.working,
        };
        apply(&mut img, &e, &cx);
        img.px.as_chunks::<4>().0.iter().map(|p| self.gs.encode([p[0], p[1], p[2]])).collect()
    }
}

/// Put the sliders into a Color Grading instance (replacing any keyframes on them).
fn write(e: &mut EffectInstance, b: &Basic) {
    for (id, v) in b.params() {
        let v = ParamValue::Float((v as f64 * 100.0).round() / 100.0);
        let p = e.params.entry(id.to_string()).or_insert_with(|| Param::new(v.clone()));
        p.keyframes.clear();
        p.value = v;
    }
    let on = ParamValue::Bool(true);
    e.params.entry("basic_on".to_string()).or_insert_with(|| Param::new(on.clone())).value = on.clone();
    e.enabled = true;
}

/// Color Grading reduced to its Basic Correction and Input LUT.
fn basic_only(e: &EffectInstance) -> EffectInstance {
    let mut e = e.clone();
    e.masks.clear();
    for id in ["creative_on", "curves_on", "wheels_on", "hsl_on", "vignette_on"] {
        let off = ParamValue::Bool(false);
        e.params.entry(id.to_string()).or_insert_with(|| Param::new(off.clone())).value = off.clone();
    }
    e
}

/// Pixels at the top and at the bottom of the range.
fn clipped(sig: &[[f32; 3]], hdr: bool) -> (usize, usize) {
    // HDR highlights above HDR White are kept, so only the dark end can clip there
    let hi = if hdr { 0 } else { sig.iter().filter(|v| v.iter().any(|q| *q >= CLIP_HIGH)).count() };
    (hi, sig.iter().filter(|v| v.iter().any(|q| *q <= CLIP_LOW)).count())
}

/// The correction for `samples`, or `None` when no frame shows enough to judge. `base` is the
/// clip's Color Grading (its Input LUT and HDR White count; its other sections are left alone).
pub fn solve(
    samples: &Samples,
    base: &EffectInstance,
    working: filmcraft_color::WorkingSpace,
    project: Option<Arc<filmcraft_project::Project>>,
    amount: f32,
) -> Option<Correction> {
    if samples.used == 0 || samples.px.is_empty() {
        return None;
    }
    let gs = GradeSpace::new(working, base.f64_at("hdr_white", Tick::ZERO) as f32);
    let hdr = gs.is_hdr();
    let mut img = Image::new(samples.px.len(), 1);
    for (d, c) in img.px.as_chunks_mut::<4>().0.iter_mut().zip(&samples.px) {
        *d = [c[0], c[1], c[2], 1.0];
    }
    let g = Grader { base: basic_only(base), img, working, project, gs };
    let source = g.run(&Basic::NEUTRAL);
    let limit = clipped(&source, hdr);
    let lin = |q: f32| gs.decode([q; 3])[1].max(1e-6);
    // where white sits: the top of an SDR signal, reference white in HDR
    let white = if hdr { gs.signal_of_nits(filmcraft_color::REFERENCE_WHITE_NITS as f32) } else { 0.96 };
    let mut b = Basic::NEUTRAL;

    // white balance: strong casts are only partly removed, as a look is more likely than an error
    let linear: Vec<[f32; 3]> = source.iter().map(|v| gs.decode(*v)).collect();
    let (cast, sure) = grey_chroma(&linear, &gs);
    let size = (cast[0] * cast[0] + cast[1] * cast[1]).sqrt();
    let kept = if size > 0.5 { (0.5 + (size - 0.5) * 0.4) / size } else { 1.0 };
    (b.temperature, b.tint) = balance(cast.map(|v| v * sure * kept));

    // light
    struct Light {
        lum: Vec<f32>,
        /// The brightest and darkest channel values that are not clipped already.
        top: f32,
        low: f32,
    }
    let light = |b: &Basic| {
        let sig = g.run(b);
        let lum = sorted(sig.iter().map(|v| luma(*v)));
        let top = sig.iter().map(|v| v[0].max(v[1]).max(v[2])).filter(|v| *v < CLIP_HIGH || hdr).fold(0.0, f32::max);
        let low = sig.iter().map(|v| v[0].min(v[1]).min(v[2])).filter(|v| *v > CLIP_LOW).fold(1.0, f32::min);
        Light { lum, top, low }
    };
    let l0 = light(&b);
    let (mid, dark) = (quantile(&l0.lum, 0.5), quantile(&l0.lum, 0.02));
    let (low_mid, high_mid) = if hdr { (0.26, 0.62) } else { (0.36, 0.66) };
    let mut bright = false;
    if mid < low_mid {
        let room = (lin(white) / lin(l0.top)).log2().max(0.0);
        // a night scene stays dark: the darker the middle, the less of the way it moves
        let want = (lin(low_mid + 0.04) / lin(mid)).log2() * (0.6 + 0.4 * smoothstep(0.02, 0.2, mid));
        // nothing near white: most likely the whole picture is too dark, not only its middle
        b.exposure = want.max(room * 0.75).min(room).clamp(0.0, 3.0);
    } else if mid > high_mid && dark > 0.14 {
        // a bright scene keeps some dark parts; without any, the exposure was too high
        bright = true;
        let sure = smoothstep(0.14, 0.35, dark);
        b.exposure = ((lin(high_mid - 0.06) / lin(mid)).log2() * 0.8 * sure).clamp(-1.5, 0.0);
    }
    let l1 = light(&b);
    let spread0 = quantile(&l1.lum, 0.95) - quantile(&l1.lum, 0.05);
    if !hdr && !bright && l1.top < 0.93 {
        b.whites = ((1.0 - (l1.top + 0.03)) / 0.15 * 100.0).clamp(0.0, 100.0);
    }
    let foot = quantile(&l1.lum, 0.005).min(l1.low + 0.02);
    if foot > 0.07 {
        b.blacks = -((foot - 0.04) / 0.15 * 100.0).clamp(0.0, 100.0);
    }
    if bright {
        b.highlights = -25.0 * smoothstep(0.7, 0.95, quantile(&l1.lum, 0.9));
    }
    let l2 = light(&b);
    let mid2 = quantile(&l2.lum, 0.5);
    if mid2 < low_mid - 0.02 {
        // exposure had no room: open the shadows instead, unless they are plain black
        let near_black = l2.lum.partition_point(|v| *v < 0.03) as f32 / l2.lum.len().max(1) as f32;
        b.shadows = 30.0 * smoothstep(0.0, 0.2, low_mid - mid2) * (1.0 - smoothstep(0.3, 0.6, near_black));
    }
    let flatness = (0.57 - (quantile(&l2.lum, 0.95) - quantile(&l2.lum, 0.05))) / 0.57;
    if flatness > 0.0 {
        // contrast turns round mid grey: in a picture that stays dark it would only darken
        b.contrast = (flatness * 130.0).clamp(0.0, 60.0) * smoothstep(low_mid - 0.16, low_mid, mid2);
    }
    if spread0 < 0.55 && foot > 0.1 {
        // a washed-out picture is short of colour too; black and white stays black and white
        let chroma = sorted(g.run(&b).iter().map(|v| {
            let o = oklab(gs.decode(*v));
            (o[1] * o[1] + o[2] * o[2]).sqrt()
        }));
        let mean = chroma.iter().sum::<f32>() / chroma.len().max(1) as f32;
        if quantile(&chroma, 0.9) > 0.015 {
            b.saturation = 100.0 + ((0.07 - mean) / 0.07 * 25.0).clamp(0.0, 20.0);
        }
    }
    b.scale(amount.clamp(0.0, 100.0) / 100.0);

    // never clip more than the source did
    let fits = |b: &Basic| {
        let c = clipped(&g.run(&b.rounded()), hdr);
        c.0 <= limit.0 && c.1 <= limit.1
    };
    for _ in 0..24 {
        if fits(&b) {
            break;
        }
        b.scale_light(0.85);
        // what the white balance alone pushes over the top, a little less exposure takes back
        if b.exposure.abs() < 0.3 && clipped(&g.run(&b), hdr).0 > limit.0 {
            b.exposure -= 0.04;
        }
    }
    if !fits(&b) {
        // even the bare white balance clips here: draw that back as well
        b.scale_light(0.0);
        while !fits(&b) && (b.temperature.abs() > 0.5 || b.tint.abs() > 0.5) {
            b.scale(0.8);
        }
        if !fits(&b) {
            b = Basic::NEUTRAL;
        }
    }
    Some(Correction { basic: b.rounded(), balance_confidence: sure })
}

/// A clip to look at, with everything its analysis needs.
struct Work {
    clip: ClipId,
    name: String,
    /// The project with the clips' effects ending before their Color Grading.
    probe: Arc<filmcraft_project::Project>,
    base: EffectInstance,
    times: Vec<Tick>,
}

#[derive(Clone, Debug)]
struct Found {
    clip: ClipId,
    name: String,
    /// `None`: nothing in the clip can be judged.
    correction: Option<Correction>,
    used: usize,
    skipped: usize,
}

/// A running Automatic Color job; applied by [`poll`] when it finishes.
pub struct PendingAuto {
    pub job: u64,
    seq: ItemId,
    results: Arc<Mutex<Option<Vec<Found>>>>,
    /// `Session::document_epoch` when the job started: ids mean something else in another project.
    epoch: u64,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The times looked at: spread over the clip, away from its very ends (fades), on whole frames.
fn times(start: Tick, duration: Tick, frame: Tick, still: bool) -> Vec<Tick> {
    let frames = (duration.0 / frame.0.max(1)).max(1);
    let n = if still { 1 } else { frames.min(FRAMES) };
    (0..n).map(|i| start + Tick(frame.0 * (frames * (2 * i + 1) / (2 * n)))).collect()
}

fn plan(s: &Session, seq_id: ItemId, clips: &[ClipId]) -> Result<Vec<Work>> {
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let def = filmcraft_project::find_effect("lumetri").ok_or_else(|| bad(CMD, "Color Grading is missing"))?;
    let video = |c: &ClipId| q.find_item(*c).filter(|(t, _)| q.track(*t).is_some_and(|t| t.kind == TrackKind::Video)).map(|(_, it)| it);
    let mut probe = (*s.project).clone();
    for c in clips.iter().filter(|c| video(c).is_some()) {
        let Some((_, it)) = probe.sequence_mut(seq_id).and_then(|q| q.find_item_mut(*c)) else { continue };
        let end = it.effects.iter().position(|e| e.effect == "lumetri").unwrap_or(it.effects.len());
        let mut n = 0;
        it.effects.retain(|e| {
            n += 1;
            n <= end || e.def().is_some_and(|d| d.intrinsic)
        });
    }
    let probe = Arc::new(probe);
    Ok(clips
        .iter()
        .filter_map(|c| {
            let it = video(c)?;
            Some(Work {
                clip: *c,
                name: it.name.clone(),
                probe: probe.clone(),
                base: it.effects.iter().find(|e| e.effect == "lumetri").cloned().unwrap_or_else(|| def.instance()),
                times: times(it.start, it.duration, q.settings.frame_rate.frame_duration(), it.frame_hold.is_some()),
            })
        })
        .collect())
}

fn run(s: &mut Session, p: &Value) -> Result<Value> {
    let seq_id = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    let amount = f64_p(p, "amount").unwrap_or(100.0);
    if !(0.0..=100.0).contains(&amount) {
        return Err(bad(CMD, "`amount` must be from 0 to 100"));
    }
    if s.auto_color_jobs.iter().any(|j| j.seq == seq_id) {
        return Err(EngineError::Other("Automatic Color is already running on this sequence".into()));
    }
    let clips = clip_p(p, "clip").map_or_else(|| clips_p(s, p), |c| vec![c]);
    if clips.len() > MAX_CLIPS {
        return Err(bad(CMD, format!("select at most {MAX_CLIPS} clips")));
    }
    let work = plan(s, seq_id, &clips)?;
    if work.is_empty() {
        return Err(bad(CMD, "select a video clip"));
    }
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let working = q.settings.color.working;
    let scale = (ANALYSIS_SIDE / q.settings.width.max(q.settings.height).max(1) as f32).min(1.0);
    let provider = s.media.provider(s.project.clone(), s.services.clone());
    let total: usize = work.iter().map(|w| w.times.len()).sum();
    let wait = bool_p(p, "wait").unwrap_or(work.len() == 1) || cfg!(target_arch = "wasm32");
    let id = s.next_job_id();
    let label = format!("Automatic Color ({} clip{})", work.len(), if work.len() == 1 { "" } else { "s" });
    let job = crate::Job::new(id, label, crate::JobKind::Other);
    job.progress.total.store(total as u64, std::sync::atomic::Ordering::Relaxed);
    let results: Arc<Mutex<Option<Vec<Found>>>> = Arc::default();
    let (prog, res, out) = (job.progress.clone(), job.result.clone(), results.clone());
    let task = move || {
        use std::sync::atomic::Ordering;
        let t0 = web_time::Instant::now();
        let opts = filmcraft_render::RenderOptions { scale, working_output: true, ..Default::default() };
        let (mut found, mut done, mut stopped) = (Vec::new(), 0u64, false);
        'clips: for w in &work {
            let gs = GradeSpace::new(working, w.base.f64_at("hdr_white", Tick::ZERO) as f32);
            let mut samples = Samples::default();
            for t in &w.times {
                if prog.cancel.load(Ordering::Relaxed) {
                    stopped = true;
                    break 'clips;
                }
                match filmcraft_render::render_clip(&w.probe, seq_id, w.clip, *t, opts, &provider) {
                    Some(img) => samples.push(&img, &gs),
                    None => samples.skipped += 1,
                }
                done += 1;
                prog.done.store(done, Ordering::Relaxed);
                *lock(&prog.status) = w.name.clone();
            }
            let correction = solve(&samples, &w.base, working, Some(w.probe.clone()), amount as f32);
            found.push(Found { clip: w.clip, name: w.name.clone(), correction, used: samples.used, skipped: samples.skipped });
        }
        let secs = t0.elapsed().as_secs_f64();
        *lock(&prog.status) = if stopped { "Stopped: nothing was changed".into() } else { format!("Looked at {done} frame(s)") };
        *lock(&res) = Some(if stopped {
            Err("stopped".to_string())
        } else {
            *lock(&out) = Some(found);
            Ok(filmcraft_export::Report { frames: done, seconds: secs, ..Default::default() })
        });
        prog.finished.store(true, Ordering::Relaxed);
    };
    if wait {
        task();
        if let Some(Err(e)) = lock(&job.result).clone() {
            return Err(EngineError::Other(e));
        }
        let found = lock(&results).take().unwrap_or_default();
        return apply_found(s, seq_id, &found);
    }
    let task = crate::export_tools::guard_job(job.progress.clone(), job.result.clone(), task);
    s.jobs.push(job);
    s.auto_color_jobs.push(PendingAuto { job: id, seq: seq_id, results, epoch: s.document_epoch });
    crate::export_tools::spawn_job(s, id, "filmcraft-auto-color", task)?;
    Ok(json!({"job": id, "frames": total}))
}

/// Apply finished jobs (one undo step each). Called once per UI frame from [`Session::poll_persistence`].
pub fn poll(s: &mut Session) {
    use std::sync::atomic::Ordering;
    let mut i = 0;
    while i < s.auto_color_jobs.len() {
        let job = s.jobs.iter().find(|j| j.id == s.auto_color_jobs[i].job);
        if !job.is_none_or(|j| j.progress.finished.load(Ordering::Relaxed)) {
            i += 1;
            continue;
        }
        let cancelled = job.is_some_and(|j| j.progress.cancel.load(Ordering::Relaxed));
        let done = s.auto_color_jobs.remove(i);
        let Some(found) = lock(&done.results).take().filter(|_| !cancelled) else { continue };
        if done.epoch != s.document_epoch {
            s.error_toast(CMD, "Automatic Color: the project was replaced; nothing was changed");
        } else if let Err(e) = apply_found(s, done.seq, &found) {
            s.error_toast(CMD, format!("Automatic Color: {e}"));
        }
    }
}

const NOTHING_TO_JUDGE: &str = "its frames are black, a single colour or empty";

fn apply_found(s: &mut Session, seq_id: ItemId, found: &[Found]) -> Result<Value> {
    let good: Vec<(ClipId, Basic)> = found.iter().filter_map(|f| f.correction.map(|c| (f.clip, c.basic))).collect();
    let unclear: Vec<&Found> = found.iter().filter(|f| f.correction.is_none()).collect();
    if good.is_empty() {
        let names: Vec<&str> = unclear.iter().map(|f| f.name.as_str()).collect();
        return Err(EngineError::Other(format!("nothing to correct in {}: {NOTHING_TO_JUDGE}", names.join(", "))));
    }
    let def = filmcraft_project::find_effect("lumetri").ok_or_else(|| bad(CMD, "Color Grading is missing"))?;
    // a clip that already has exactly these sliders needs no undo step
    let mut graded = Vec::new();
    {
        let q = s.project.sequence(seq_id).ok_or(EngineError::NoSequence)?;
        for (clip, b) in &good {
            let Some((_, it)) = q.find_item(*clip) else { continue };
            let old = it.effects.iter().find(|e| e.effect == "lumetri");
            let mut new = old.cloned().unwrap_or_else(|| def.instance());
            write(&mut new, b);
            if old != Some(&new) && !(old.is_none() && *b == Basic::NEUTRAL) {
                graded.push((*clip, new));
            }
        }
    }
    if !graded.is_empty() {
        s.edit("Automatic Color", |pr, _| {
            let q = pr.sequence_mut(seq_id).ok_or(EngineError::NoSequence)?;
            for (clip, new) in &graded {
                let Some((_, it)) = q.find_item_mut(*clip) else { continue };
                match it.effects.iter_mut().find(|e| e.effect == "lumetri") {
                    Some(e) => *e = new.clone(),
                    None => it.effects.push(new.clone()),
                }
            }
            Ok(())
        })?;
    }
    if !unclear.is_empty() {
        let names: Vec<&str> = unclear.iter().map(|f| f.name.as_str()).collect();
        s.toast(format!("Automatic Color left {} alone: {NOTHING_TO_JUDGE}", names.join(", ")));
    }
    let clips: Vec<Value> = found
        .iter()
        .map(|f| {
            let mut v = json!({"clip": f.clip.0, "name": f.name, "framesUsed": f.used, "framesSkipped": f.skipped});
            match &f.correction {
                Some(c) => {
                    v["values"] = c.basic.params().iter().map(|(k, x)| (k.to_string(), json!((*x as f64 * 100.0).round() / 100.0))).collect();
                    v["balanceConfidence"] = json!((c.balance_confidence as f64 * 100.0).round() / 100.0);
                    v["changed"] = json!(graded.iter().any(|g| g.0 == f.clip));
                }
                None => v["skipped"] = json!(NOTHING_TO_JUDGE),
            }
            v
        })
        .collect();
    Ok(json!({"clips": clips, "changed": graded.len()}))
}
