//! Premiere Pro projects through `file.import`: the user's path from the document on disk to a
//! saved FilmCraft project that opens again, with the media the project names linked.

use filmcraft_media::DemoScene;
use filmcraft_project::ItemId;
use filmcraft_time::{TICKS_PER_SECOND, Tick};
use serde_json::json;

use crate::Session;
use crate::media_test_util::{make_movie, tmp_dir};

/// Premiere's orange marker colour, stored as `0xAABBGGRR`.
const MARKER_RGB: [u8; 3] = [0xe9, 0x6f, 0x24];

/// One sequence with a linked video and audio clip of `media` (3 s to 5 s, from 1 s into the
/// media) and an orange marker at 2 s, in Premiere's uncompressed project XML. The same document
/// as craft-prproj's `linked_av_xml` mapping test (storytold/craft-libs#6573) with its media path a
/// parameter, plus a marker record in the shape of craft-prproj's `marker_fixture`.
pub(crate) fn linked_av_project(media: &str) -> String {
    let t = TICKS_PER_SECOND;
    let (start, end) = (3 * t, 5 * t);
    let [r, g, b] = MARKER_RGB.map(u32::from);
    let color = 0xff00_0000 | b << 16 | g << 8 | r;
    let marker = format!(r#"{{"DVAMarker":{{"mCuePointList":[{{"mKey":"k","mValue":"{{\"color\":{color}}}"}}],"mName":"note","mStartTime":{{"ticks":{two}}},"mType":"Comment"}}}}"#, two = 2 * t)
        .replace('"', "&quot;");
    format!(
        r#"<PremiereData>
<Sequence ObjectUID="s"><MarkerOwner><Markers ObjectRef="sm"/></MarkerOwner><Name>Example</Name><TrackGroups><TrackGroup><Second ObjectRef="vg"/></TrackGroup><TrackGroup><Second ObjectRef="ag"/></TrackGroup></TrackGroups></Sequence>
<VideoTrackGroup ObjectID="vg"><TrackGroup><FrameRate>10584000000</FrameRate><Tracks><Track ObjectURef="vt"/></Tracks></TrackGroup></VideoTrackGroup>
<AudioTrackGroup ObjectID="ag"><TrackGroup><FrameRate>5292000</FrameRate><Tracks><Track ObjectURef="at"/></Tracks></TrackGroup></AudioTrackGroup>
<VideoClipTrack ObjectUID="vt"><ClipTrack><Track><Index>0</Index></Track><ClipItems><TrackItems><TrackItem ObjectRef="v"/></TrackItems></ClipItems></ClipTrack></VideoClipTrack>
<AudioClipTrack ObjectUID="at"><ClipTrack><Track><Index>0</Index></Track><ClipItems><TrackItems><TrackItem ObjectRef="a"/></TrackItems></ClipItems></ClipTrack></AudioClipTrack>
<VideoClipTrackItem ObjectID="v"><ClipTrackItem><TrackItem><Start>{start}</Start><End>{end}</End></TrackItem><SubClip ObjectRef="sv"/></ClipTrackItem></VideoClipTrackItem>
<AudioClipTrackItem ObjectID="a"><ClipTrackItem><TrackItem><Start>{start}</Start><End>{end}</End></TrackItem><SubClip ObjectRef="sa"/></ClipTrackItem></AudioClipTrackItem>
<SubClip ObjectID="sv"><Name>example.mov</Name><Clip ObjectRef="vc"/></SubClip><SubClip ObjectID="sa"><Name>example.mov</Name><Clip ObjectRef="ac"/></SubClip>
<VideoClip ObjectID="vc"><InPoint>{t}</InPoint><OutPoint>{start}</OutPoint><PlaybackSpeed>1</PlaybackSpeed></VideoClip>
<AudioClip ObjectID="ac"><InPoint>{t}</InPoint><OutPoint>{start}</OutPoint><PlaybackSpeed>1</PlaybackSpeed></AudioClip>
<Media><Title>example.mov</Title><FilePath>{media}</FilePath></Media>
<Markers ObjectID="sm"><Markers><Marker Index="0"><Second ObjectRef="m"/></Marker></Markers></Markers>
<Marker ObjectID="m"><DVAMarker>{marker}</DVAMarker></Marker>
<Link ObjectID="link"><TrackItemGroup><TrackItems><TrackItem ObjectRef="v"/><TrackItem ObjectRef="a"/></TrackItems></TrackItemGroup></Link>
</PremiereData>"#
    )
}

#[test]
fn a_premiere_project_imports_with_its_media_linked_and_the_saved_project_opens_again() {
    let d = tmp_dir("prproj-import");
    let movie = d.join("example.mov");
    make_movie(&movie, DemoScene::OceanSunset, 64, 36, 96);
    let doc = d.join("edit.prproj");
    std::fs::write(&doc, linked_av_project(&movie.to_string_lossy())).unwrap();
    let mut s = Session::default();
    let r = s.execute("file.import", json!({"paths": [doc.to_string_lossy()]})).unwrap();
    assert_eq!(r["errors"].as_array().map(Vec::len), Some(0), "{r}");
    let report = &r["documents"][0];
    assert_eq!((report["linkedMedia"].as_u64(), report["offlineMedia"].as_array().map(Vec::len)), (Some(1), Some(0)), "{report}");
    let seq = ItemId(r["sequences"][0].as_u64().unwrap_or_else(|| panic!("no sequence in {r}")));
    let q = s.project.sequence(seq).unwrap();
    let (v, a) = (&q.video_tracks[0].items[0], &q.audio_tracks[0].items[0]);
    assert!(v.link.is_some() && v.link == a.link, "Premiere's link group stays one");
    assert_eq!(v.item, a.item, "one media item for both");
    assert_eq!((a.start, a.duration, a.source_in), (Tick(3 * TICKS_PER_SECOND), Tick(2 * TICKS_PER_SECOND), Tick(TICKS_PER_SECOND)));
    assert_eq!(q.markers.iter().map(|m| m.rgb()).collect::<Vec<_>>(), [MARKER_RGB], "the marker keeps Premiere's colour");
    // the saved file opens again and holds the same project
    let path = d.join("p.fcproj").to_string_lossy().to_string();
    s.execute("file.saveAs", json!({"path": path})).unwrap();
    let mut t = Session::default();
    t.execute("file.open", json!({"path": path})).unwrap();
    assert_eq!(filmcraft_format::encode(&t.project, false), filmcraft_format::encode(&s.project, false));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn what_a_premiere_import_could_not_read_is_in_its_report() {
    let d = tmp_dir("prproj-report");
    let doc = d.join("edit.prproj");
    let xml = linked_av_project("/nowhere/example.mov").replace("<FrameRate>10584000000</FrameRate>", "");
    std::fs::write(&doc, xml).unwrap();
    let mut s = Session::default();
    let r = s.execute("file.import", json!({"paths": [doc.to_string_lossy()]})).unwrap();
    let notes = r["documents"][0]["report"].as_array().unwrap();
    assert!(notes.iter().any(|n| n.as_str().is_some_and(|n| n.contains("frame rate"))), "{r}");
    assert_eq!(r["documents"][0]["offlineMedia"].as_array().map(Vec::len), Some(1), "{r}");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_damaged_premiere_project_is_reported_not_skipped() {
    let d = tmp_dir("prproj-damaged");
    let doc = d.join("edit.prproj");
    std::fs::write(&doc, [0x1f, 0x8b, 8, 0, 0, 0]).unwrap();
    let mut s = Session::default();
    let before = s.project.items.len();
    let r = s.execute("file.import", json!({"paths": [doc.to_string_lossy()]}));
    let errors = r.as_ref().map_or(1, |v| v["errors"].as_array().map_or(0, Vec::len));
    assert!(errors > 0, "the user is told: {r:?}");
    assert_eq!(s.project.items.len(), before, "nothing half-imported");
    let _ = std::fs::remove_dir_all(&d);
}

/// Premiere's text payload as craft-prproj reads it: a length before the words.
fn payload(text: &str) -> String {
    let mut bytes = b"synthetic-envelope".to_vec();
    bytes.extend(u32::try_from(text.len()).unwrap().to_le_bytes());
    bytes.extend(text.as_bytes());
    bytes.push(0);
    base64(&bytes)
}

fn base64(bytes: &[u8]) -> String {
    const SET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in bytes.chunks(3) {
        let n = (u32::from(c[0]) << 16) | (u32::from(*c.get(1).unwrap_or(&0)) << 8) | u32::from(*c.get(2).unwrap_or(&0));
        for i in 0..4 {
            out.push(if i <= c.len() { char::from(SET[(n >> (18 - 6 * i) & 63) as usize]) } else { '=' });
        }
    }
    out
}

/// The caption shape is craft-prproj's own test fixture's (`repeated_caption_block`).
#[test]
fn premiere_captions_come_in_with_their_words_and_times() {
    let d = tmp_dir("prproj-captions");
    let movie = d.join("example.mov");
    make_movie(&movie, DemoScene::OceanSunset, 64, 36, 96);
    let t = TICKS_PER_SECOND;
    let caption = |id: &str, from: i64, to: i64, text: &str| {
        format!(
            r#"<CaptionTrackItem ObjectID="{id}"><TrackItem><Start>{}</Start><End>{}</End></TrackItem><BlockVectorItem ObjectRef="{id}b"/></CaptionTrackItem>
<BlockVectorItem ObjectID="{id}b"><FormattedTextData>{}</FormattedTextData></BlockVectorItem>"#,
            from * t,
            to * t,
            payload(text)
        )
    };
    let tracks = format!(
        r#"<CaptionTrackGroup ObjectID="cg"><TrackGroup><Tracks><Track ObjectURef="ct"/></Tracks></TrackGroup></CaptionTrackGroup>
<CaptionTrack ObjectUID="ct"><ClipTrack><Track><Index>0</Index></Track><ClipItems><TrackItems><TrackItem ObjectRef="c1"/><TrackItem ObjectRef="c2"/></TrackItems></ClipItems></ClipTrack></CaptionTrack>
{}{}</PremiereData>"#,
        caption("c1", 0, 2, "Hello there"),
        caption("c2", 2, 4, "Second line")
    );
    let xml = linked_av_project(&movie.to_string_lossy())
        .replace("</TrackGroups>", r#"<TrackGroup><Second ObjectRef="cg"/></TrackGroup></TrackGroups>"#)
        .replace("</PremiereData>", &tracks);
    let doc = d.join("captions.prproj");
    std::fs::write(&doc, xml).unwrap();
    let mut s = Session::default();
    let r = s.execute("file.import", json!({"paths": [doc.to_string_lossy()]})).unwrap();
    let seq = ItemId(r["sequences"][0].as_u64().unwrap_or_else(|| panic!("no sequence in {r}")));
    let q = s.project.sequence(seq).unwrap();
    assert_eq!(q.caption_tracks.len(), 1, "{r}");
    let lines: Vec<_> = q.caption_tracks[0].captions.iter().map(|c| (c.start.0 / t, c.end().0 / t, c.text.as_str())).collect();
    assert_eq!(lines, [(0, 2, "Hello there"), (2, 4, "Second line")]);
    let _ = std::fs::remove_dir_all(&d);
}
