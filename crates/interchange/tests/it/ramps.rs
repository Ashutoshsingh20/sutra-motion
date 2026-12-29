//! Speed ramps: no format carries them, so every export says so and keeps the cuts.

use filmcraft_interchange::{ExportOptions, Format, aaf, export, import, omf};
use filmcraft_project::{Interpolation, ItemId, Keyframe, ParamValue, Project, TrackKind, find_effect};
use filmcraft_time::FrameRate;

use crate::support::{clip, link, media, sequence};

/// (the rate an EDL, which does not say, is read at)
const R: FrameRate = FrameRate::FPS_24;

/// A picture and its sound: media frames 50 to 250 at 100 %, then 300 % from media frame 100, in 100
/// timeline frames (an average of 200 %); then an ordinary clip.
fn project(ramped: bool) -> (Project, ItemId) {
    let mut p = Project::new("P");
    let a = media(&mut p, "/media/run.mov", true, true, R);
    let s = sequence(&mut p, "Edit", R, false);
    let v = clip(&mut p, s, TrackKind::Video, 0, a, 0..100, 50);
    let sound = clip(&mut p, s, TrackKind::Audio, 0, a, 0..100, 50);
    clip(&mut p, s, TrackKind::Video, 0, a, 100..150, 400);
    link(&mut p, s, &[v, sound]);
    if ramped {
        for c in [v, sound] {
            let (_, it) = p.sequence_mut(s).unwrap().find_item_mut(c).unwrap();
            if it.effect("time_remap").is_none() {
                it.effects.push(find_effect("time_remap").unwrap().instance());
            }
            let keys = [(0, 100.0), (100, 300.0)].map(|(frame, percent)| {
                let mut k = Keyframe::new(R.tick_of(frame), ParamValue::Float(percent));
                k.interp = Interpolation::Hold;
                k
            });
            it.effect_mut("time_remap").unwrap().param_mut("speed").unwrap().keyframes = keys.to_vec();
            assert_eq!(it.source_out(), R.tick_of(250));
        }
    }
    (p, s)
}

#[test]
fn text_formats_write_the_average_speed_and_report_the_ramp() {
    for format in [Format::Edl, Format::Fcp7Xml, Format::Fcpxml] {
        let (p, s) = project(true);
        let (bytes, report) = export(&p, s, format, &ExportOptions::default()).unwrap();
        assert!(report.has_warnings() && report.mentions("speed ramps") && report.mentions("\"run.mov\" at 200.0 %"), "{format:?}: {report}");
        let (back, _) = import(&bytes, format, None).unwrap();
        let q = back.project.sequence(back.sequences[0]).unwrap();
        let it = &q.video_tracks[0].items[0];
        assert_eq!((it.start, it.duration, it.source_in, it.speed), (R.tick_of(0), R.tick_of(100), R.tick_of(50), 2.0), "{format:?}");
        assert!(!it.is_ramped());
        assert_eq!(q.video_tracks[0].items[1].start, R.tick_of(100), "{format:?}");
        // without a ramp there is nothing to report
        let (p, s) = project(false);
        let (_, report) = export(&p, s, format, &ExportOptions::default()).unwrap();
        assert!(!report.mentions("ramp"), "{format:?}: {report}");
    }
}

#[test]
fn otio_warns_other_programs_miss_the_ramp_and_reads_it_back() {
    let (p, s) = project(true);
    let (bytes, report) = export(&p, s, Format::Otio, &ExportOptions::default()).unwrap();
    assert!(report.has_warnings() && report.mentions("speed ramps"), "{report}");
    let (back, _) = import(&bytes, Format::Otio, None).unwrap();
    let q = back.project.sequence(back.sequences[0]).unwrap();
    let (was, now) = (&p.sequence(s).unwrap().video_tracks[0].items[0], &q.video_tracks[0].items[0]);
    assert_eq!(now.ramp_param(), was.ramp_param());
    for f in 0..100 {
        assert_eq!(now.source_time_at(R.tick_of(f)), was.source_time_at(R.tick_of(f)));
    }
}

#[test]
fn binary_formats_report_the_ramp() {
    let (p, s) = project(true);
    let (_, report) = aaf::export(&p, s, &Default::default()).unwrap();
    assert!(report.has_warnings() && report.mentions("speed ramps"), "{report}");
    let (_, report) = omf::export(&p, s, &Default::default()).unwrap();
    assert!(report.has_warnings() && report.mentions("speed ramps"), "{report}");
}

#[test]
fn a_ramp_inside_a_nested_sequence_is_reported() {
    let (mut p, inner) = project(true);
    let outer = sequence(&mut p, "Outer", R, false);
    clip(&mut p, outer, TrackKind::Video, 0, inner, 0..50, 0);
    let (_, report) = export(&p, outer, Format::Fcp7Xml, &ExportOptions::default()).unwrap();
    assert!(report.mentions("speed ramps"), "{report}");
}
