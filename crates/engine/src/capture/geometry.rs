//! Screen recording geometry: what size a recording gets, which choices a source allows, and how
//! screen points become recording pixels.
//!
//! The system describes displays, windows and regions in *points*; a Retina display has more
//! pixels than points (its `scale`). Everything here is pure, so mixed-density setups can be
//! tested without a display.

use serde::{Deserialize, Serialize};

/// A rectangle in points or pixels (origin top left).
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Area {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Area {
    pub fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self { x, y, width, height }
    }
    fn finite(&self) -> bool {
        [self.x, self.y, self.width, self.height].iter().all(|v| v.is_finite())
    }
}

/// The smallest region that can be recorded, in points: below it encoders refuse the size.
pub const MIN_REGION: f64 = 64.0;
/// The largest side a recording may have (HEVC level limits and the hardware encoders).
pub const MAX_SIDE: u32 = 8192;
/// The largest picture recorded as H.264; anything larger is recorded as H.265.
pub const H264_MAX: (u32, u32) = (4096, 2304);

/// `region` (display points) moved and cut to lie inside a display of `width` × `height` points,
/// at least [`MIN_REGION`] on each side. `None` when the numbers are not finite or the display is
/// smaller than the minimum.
pub fn clamp_region(region: Area, width: f64, height: f64) -> Option<Area> {
    if !region.finite() || !width.is_finite() || !height.is_finite() || width < MIN_REGION || height < MIN_REGION {
        return None;
    }
    // a rectangle dragged from its far corner has negative sides
    let (x0, x1) = (region.x.min(region.x + region.width), region.x.max(region.x + region.width));
    let (y0, y1) = (region.y.min(region.y + region.height), region.y.max(region.y + region.height));
    let w = (x1.min(width) - x0.max(0.0)).clamp(MIN_REGION, width).round();
    let h = (y1.min(height) - y0.max(0.0)).clamp(MIN_REGION, height).round();
    Some(Area::new(x0.clamp(0.0, (width - w).max(0.0)).round(), y0.clamp(0.0, (height - h).max(0.0)).round(), w, h))
}

/// The recording's resolution.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Resolution {
    /// Every pixel of the source.
    #[default]
    Native,
    /// One pixel per point: a Retina source at the size it looks.
    Points,
    #[serde(rename = "2160p")]
    P2160,
    #[serde(rename = "1440p")]
    P1440,
    #[serde(rename = "1080p")]
    P1080,
    #[serde(rename = "720p")]
    P720,
}

impl Resolution {
    pub const ALL: [Resolution; 6] = [Resolution::Native, Resolution::Points, Resolution::P2160, Resolution::P1440, Resolution::P1080, Resolution::P720];

    pub fn id(self) -> &'static str {
        match self {
            Resolution::Native => "native",
            Resolution::Points => "points",
            Resolution::P2160 => "2160p",
            Resolution::P1440 => "1440p",
            Resolution::P1080 => "1080p",
            Resolution::P720 => "720p",
        }
    }
    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|r| r.id().eq_ignore_ascii_case(id))
    }
    pub fn label(self) -> &'static str {
        match self {
            Resolution::Native => "Native",
            Resolution::Points => "Standard (1x)",
            Resolution::P2160 => "2160p",
            Resolution::P1440 => "1440p",
            Resolution::P1080 => "1080p",
            Resolution::P720 => "720p",
        }
    }
    /// The frame a fixed resolution fits the picture into, landscape (long side, short side).
    fn frame(self) -> Option<(f64, f64)> {
        match self {
            Resolution::Native | Resolution::Points => None,
            Resolution::P2160 => Some((3840.0, 2160.0)),
            Resolution::P1440 => Some((2560.0, 1440.0)),
            Resolution::P1080 => Some((1920.0, 1080.0)),
            Resolution::P720 => Some((1280.0, 720.0)),
        }
    }
}

/// The nearest even number of pixels to `v`, from 2 to [`MAX_SIDE`]: 4:2:0 video needs even sides.
fn even(v: f64) -> u32 {
    let half = (v / 2.0).round().clamp(1.0, f64::from(MAX_SIDE / 2));
    half as u32 * 2
}

/// The size in pixels of a recording of `width` × `height` points at `scale` pixels per point.
/// The aspect ratio is the source's, a fixed resolution never enlarges the source, and a source
/// larger than [`MAX_SIDE`] is reduced to it.
pub fn output_size(width: f64, height: f64, scale: f64, resolution: Resolution) -> (u32, u32) {
    let clean = |v: f64| if v.is_finite() && v > 0.0 { v } else { 1.0 };
    let (w, h, scale) = (clean(width), clean(height), clean(scale));
    let (pw, ph) = (w * scale, h * scale);
    let wanted = match resolution {
        Resolution::Native => 1.0,
        Resolution::Points => (1.0 / scale).min(1.0),
        fixed => fixed.frame().map_or(1.0, |(long, short)| {
            // a portrait source fits the frame turned on its side
            let (fw, fh) = if pw >= ph { (long, short) } else { (short, long) };
            (fw / pw).min(fh / ph).min(1.0)
        }),
    };
    let limit = (f64::from(MAX_SIDE) / pw).min(f64::from(MAX_SIDE) / ph).min(1.0);
    let k = wanted.min(limit);
    (even(pw * k), even(ph * k))
}

/// One entry of the resolution menu for a source.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolutionChoice {
    pub id: &'static str,
    pub label: &'static str,
    pub width: u32,
    pub height: u32,
    /// Why the choice makes no sense for this source; it is shown disabled with this reason.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disabled: Option<&'static str>,
}

/// The resolutions offered for a source of `width` × `height` points at `scale`.
pub fn resolution_choices(width: f64, height: f64, scale: f64) -> Vec<ResolutionChoice> {
    let native = output_size(width, height, scale, Resolution::Native);
    Resolution::ALL
        .into_iter()
        .map(|r| {
            let (w, h) = output_size(width, height, scale, r);
            let disabled = match r {
                Resolution::Native => None,
                Resolution::Points if scale <= 1.0 => Some("this source has one pixel per point already"),
                Resolution::Points => None,
                _ if (w, h) == native => Some("the source has no more pixels than its native size"),
                _ => None,
            };
            ResolutionChoice { id: r.id(), label: r.label(), width: w, height: h, disabled }
        })
        .collect()
}

/// Recording quality: how many bits a pixel gets.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Quality {
    Small,
    #[default]
    Standard,
    High,
}

impl Quality {
    pub const ALL: [Quality; 3] = [Quality::Small, Quality::Standard, Quality::High];
    pub fn id(self) -> &'static str {
        match self {
            Quality::Small => "small",
            Quality::Standard => "standard",
            Quality::High => "high",
        }
    }
    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|q| q.id().eq_ignore_ascii_case(id))
    }
    pub fn label(self) -> &'static str {
        match self {
            Quality::Small => "Smaller file",
            Quality::Standard => "Standard",
            Quality::High => "High",
        }
    }
}

/// The video codec of a recording.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum VideoCodec {
    H264,
    H265,
}

/// H.264 up to [`H264_MAX`] (every hardware encoder takes it), H.265 above.
pub fn codec_for(width: u32, height: u32) -> VideoCodec {
    let (long, short) = (width.max(height), width.min(height));
    if long <= H264_MAX.0 && short <= H264_MAX.1 { VideoCodec::H264 } else { VideoCodec::H265 }
}

/// The average video bitrate asked of the encoder, in bits per second. Screen content is mostly
/// still, so files usually come out smaller than this.
pub fn video_bitrate(width: u32, height: u32, fps: u32, quality: Quality) -> u64 {
    let per_pixel = match quality {
        Quality::Small => 0.045,
        Quality::Standard => 0.09,
        Quality::High => 0.18,
    };
    // the second 30 frames of a 60 fps recording cost less than the first
    let rate = f64::from(fps.min(30)) + f64::from(fps.saturating_sub(30)) * 0.6;
    let bits = f64::from(width) * f64::from(height) * rate * per_pixel;
    (bits.round() as u64).clamp(1_000_000, 120_000_000)
}

/// Bytes a second of recording takes at most by the estimate: video plus 24-bit 48 kHz sound.
pub fn bytes_per_second(bitrate: u64, audio_channels: u32) -> u64 {
    (bitrate / 8).saturating_add(u64::from(audio_channels).saturating_mul(48_000 * 3))
}

/// Maps global screen points to recording pixels: the source's rectangle on screen, and the part
/// of the recording's picture it is drawn into.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PointerMap {
    /// The recorded rectangle in global screen points (origin top left of the main display).
    pub screen: Area,
    /// Where that rectangle is in the recording, in pixels.
    pub picture: Area,
}

impl PointerMap {
    /// The whole of `screen` fills a `width` × `height` recording.
    pub fn full(screen: Area, width: u32, height: u32) -> Self {
        Self { screen, picture: Area::new(0.0, 0.0, f64::from(width), f64::from(height)) }
    }
    /// The recording pixel of a screen point, and whether it is inside the recorded rectangle.
    /// `None` when the map or the point has no finite position.
    pub fn map(&self, x: f64, y: f64) -> Option<(f64, f64, bool)> {
        let (s, p) = (self.screen, self.picture);
        if !(s.finite() && p.finite() && x.is_finite() && y.is_finite()) || s.width <= 0.0 || s.height <= 0.0 {
            return None;
        }
        let (u, v) = ((x - s.x) / s.width, (y - s.y) / s.height);
        let inside = (0.0..=1.0).contains(&u) && (0.0..=1.0).contains(&v);
        Some((p.x + u * p.width, p.y + v * p.height, inside))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_retina_display_records_its_pixels_or_its_points() {
        // a 13" MacBook Air: 1470 × 956 points at 2x
        assert_eq!(output_size(1470.0, 956.0, 2.0, Resolution::Native), (2940, 1912));
        assert_eq!(output_size(1470.0, 956.0, 2.0, Resolution::Points), (1470, 956));
        // a 1080p display at 1x beside it
        assert_eq!(output_size(1920.0, 1080.0, 1.0, Resolution::Native), (1920, 1080));
        assert_eq!(output_size(1920.0, 1080.0, 1.0, Resolution::Points), (1920, 1080));
        // scaled modes are not whole multiples
        assert_eq!(output_size(1000.0, 500.0, 1.5, Resolution::Points), (1000, 500));
    }

    #[test]
    fn a_fixed_resolution_keeps_the_aspect_and_never_enlarges() {
        let (w, h) = output_size(1470.0, 956.0, 2.0, Resolution::P1080);
        assert!(w <= 1920 && h == 1080, "{w}x{h}");
        assert!((f64::from(w) / f64::from(h) - 1470.0 / 956.0).abs() < 0.002);
        assert_eq!(output_size(800.0, 600.0, 1.0, Resolution::P2160), (800, 600));
        // a portrait window fits a frame standing on its short side
        assert_eq!(output_size(900.0, 1600.0, 2.0, Resolution::P1080), (1080, 1920));
    }

    #[test]
    fn every_size_is_even_and_within_the_encoder_limit() {
        for (w, h, s) in [(333.0, 777.0, 1.0), (1.0, 1.0, 1.0), (6016.0, 3384.0, 2.0), (f64::NAN, -3.0, 0.0), (1e12, 10.0, 3.0)] {
            for r in Resolution::ALL {
                let (ow, oh) = output_size(w, h, s, r);
                assert!(ow % 2 == 0 && oh % 2 == 0 && ow >= 2 && oh >= 2 && ow <= MAX_SIDE && oh <= MAX_SIDE, "{w}x{h}@{s} {r:?}: {ow}x{oh}");
            }
        }
    }

    #[test]
    fn choices_that_change_nothing_are_disabled_with_a_reason() {
        let c = resolution_choices(1920.0, 1080.0, 1.0);
        let find = |id: &str| c.iter().find(|x| x.id == id).unwrap();
        assert!(find("native").disabled.is_none());
        assert!(find("points").disabled.is_some());
        assert!(find("2160p").disabled.is_some());
        assert!(find("1080p").disabled.is_some());
        assert!(find("720p").disabled.is_none());
    }

    #[test]
    fn regions_are_cut_to_the_display_and_can_be_dragged_backwards() {
        assert_eq!(clamp_region(Area::new(100.0, 50.0, 400.0, 300.0), 1470.0, 956.0), Some(Area::new(100.0, 50.0, 400.0, 300.0)));
        assert_eq!(clamp_region(Area::new(500.0, 350.0, -400.0, -300.0), 1470.0, 956.0), Some(Area::new(100.0, 50.0, 400.0, 300.0)));
        assert_eq!(clamp_region(Area::new(1400.0, 900.0, 400.0, 300.0), 1470.0, 956.0), Some(Area::new(1400.0, 892.0, 70.0, 64.0)));
        let whole = clamp_region(Area::new(-50.0, -50.0, 9000.0, 9000.0), 1470.0, 956.0).unwrap();
        assert_eq!(whole, Area::new(0.0, 0.0, 1470.0, 956.0));
        assert_eq!(clamp_region(Area::new(f64::NAN, 0.0, 10.0, 10.0), 1470.0, 956.0), None);
        assert_eq!(clamp_region(Area::new(0.0, 0.0, 10.0, 10.0), 10.0, 10.0), None);
    }

    #[test]
    fn large_pictures_are_h265() {
        assert_eq!(codec_for(2940, 1912), VideoCodec::H264);
        assert_eq!(codec_for(1080, 1920), VideoCodec::H264);
        assert_eq!(codec_for(6016, 3384), VideoCodec::H265);
    }

    #[test]
    fn bitrate_rises_with_size_rate_and_quality() {
        let b = |w, h, f, q| video_bitrate(w, h, f, q);
        assert!(b(1920, 1080, 60, Quality::Standard) > b(1920, 1080, 30, Quality::Standard));
        assert!(b(1920, 1080, 60, Quality::Standard) < 2 * b(1920, 1080, 30, Quality::Standard));
        assert!(b(1920, 1080, 30, Quality::High) > b(1920, 1080, 30, Quality::Small));
        assert!(b(2, 2, 30, Quality::Small) >= 1_000_000);
        assert_eq!(bytes_per_second(8_000_000, 3), 1_000_000 + 3 * 144_000);
    }

    #[test]
    fn pointer_positions_follow_the_source_on_a_second_display() {
        // a 2x display to the left of the main one: negative global coordinates
        let m = PointerMap::full(Area::new(-1470.0, 100.0, 1470.0, 956.0), 2940, 1912);
        assert_eq!(m.map(-1470.0, 100.0), Some((0.0, 0.0, true)));
        assert_eq!(m.map(-735.0, 578.0), Some((1470.0, 956.0, true)));
        assert!(!m.map(10.0, 100.0).unwrap().2, "a click on the main display is outside");
        assert_eq!(m.map(f64::NAN, 0.0), None);
        assert_eq!(PointerMap::full(Area::default(), 10, 10).map(0.0, 0.0), None);
    }
}
