//! Track names: `sequence.renameTrack` (Sequence ▸ Rename Track…, and a double click on the name in
//! a track's header).
//!
//! A name is only shown (track headers, mixers, the lists of the track dialogs). Commands keep
//! addressing tracks by id or by place ("V1", "A2"), whatever the tracks are called.

use filmcraft_project::{TrackId, TrackKind};
use serde_json::{Value, json};

use crate::commands::{CommandSpec, bad, has_seq, str_p, track_p};
use crate::{EngineError, Result, Session};

const CMD: &str = "sequence.renameTrack";
/// Longest name kept, in characters.
pub const MAX_NAME: usize = 100;

pub(crate) fn commands() -> Vec<CommandSpec> {
    vec![CommandSpec {
        id: CMD,
        label: "Rename Track…",
        menu: &["Sequence"],
        shortcut: None,
        params: r#"{"track":"V1"|"A2"|"S1"|"C1"|id,"name":str} (an empty name gives the default name back)"#,
        enabled: has_seq,
        run: rename,
        journal: true,
        named: crate::commands::NamedKeys::NONE,
    }]
}

/// The track `v` names: video, audio, submix ("S1") or caption ("C1") tracks.
fn any_track(s: &Session, p: &Value) -> Result<TrackId> {
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let v = p.get("track").filter(|v| !v.is_null()).ok_or_else(|| bad(CMD, "need `track`"))?;
    if let Some(id) = v.as_u64().map(TrackId).filter(|id| q.caption_track(*id).is_some() || q.submix_tracks.iter().any(|t| t.id == *id)) {
        return Ok(id);
    }
    let nth = |pre: [char; 2]| v.as_str().and_then(|n| n.strip_prefix(pre)).and_then(|n| n.parse::<usize>().ok()).and_then(|n| n.checked_sub(1));
    let special =
        nth(['S', 's']).and_then(|i| q.submix_tracks.get(i)).map(|t| t.id).or_else(|| nth(['C', 'c']).and_then(|i| q.caption_tracks.get(i)).map(|t| t.id));
    match special {
        Some(id) => Ok(id),
        None => track_p(s, p, "track", CMD)?.ok_or_else(|| bad(CMD, "need `track`")),
    }
}

/// The name a track has until it is given one.
fn default_name(q: &filmcraft_project::Sequence, id: TrackId) -> Option<String> {
    if let Some(i) = q.submix_tracks.iter().position(|t| t.id == id) {
        return Some(format!("Submix {}", i + 1));
    }
    if let Some(t) = q.caption_track(id) {
        return Some(t.format.label().to_string());
    }
    let kind = q.track(id)?.kind;
    let (word, list) = if kind == TrackKind::Video { ("Video", &q.video_tracks) } else { ("Audio", &q.audio_tracks) };
    list.iter().position(|t| t.id == id).map(|i| format!("{word} {}", i + 1))
}

fn rename(s: &mut Session, p: &Value) -> Result<Value> {
    let id = any_track(s, p)?;
    // one line of text: a pasted line break or tab becomes a space
    let asked = str_p(p, "name").ok_or_else(|| bad(CMD, "need `name`"))?;
    let name = asked.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.chars().any(char::is_control) {
        return Err(bad(CMD, "the name has characters that cannot be shown"));
    }
    if name.chars().count() > MAX_NAME {
        return Err(bad(CMD, format!("a track name has at most {MAX_NAME} characters")));
    }
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let name = if name.is_empty() { default_name(q, id).ok_or(filmcraft_edit::EditError::NoTrack(id))? } else { name };
    let now = q.caption_track(id).map(|t| &t.name).or_else(|| q.track(id).or_else(|| q.submix_tracks.iter().find(|t| t.id == id)).map(|t| &t.name));
    if now == Some(&name) {
        return Ok(json!({"track": id.0, "name": name, "changed": false}));
    }
    s.edit_sequence("Rename Track", |q, _, _| {
        if let Some(t) = q.caption_tracks.iter_mut().find(|t| t.id == id) {
            t.name = name.clone();
        } else if let Some(t) = q.submix_tracks.iter_mut().find(|t| t.id == id) {
            t.name = name.clone();
        } else {
            q.track_mut(id).ok_or(filmcraft_edit::EditError::NoTrack(id))?.name = name.clone();
        }
        Ok(())
    })?;
    Ok(json!({"track": id.0, "name": name, "changed": true}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(s: &Session) -> Vec<String> {
        let q = s.active_sequence().unwrap();
        q.video_tracks.iter().chain(&q.audio_tracks).chain(&q.submix_tracks).map(|t| t.name.clone()).collect()
    }

    #[test]
    fn a_name_is_saved_undone_and_never_taken_for_a_place() {
        let mut s = Session::default();
        s.execute("file.newSequence", json!({"name": "S", "video": 2, "audio": 2})).unwrap();
        s.execute("mixer.addSubmix", json!({})).unwrap();
        // a name that reads like another track's place
        s.execute(CMD, json!({"track": "V1", "name": "  V2\n"})).unwrap();
        s.execute(CMD, json!({"track": "A2", "name": "Boom mic"})).unwrap();
        s.execute(CMD, json!({"track": "S1", "name": "Dialogue"})).unwrap();
        assert_eq!(names(&s), ["V2", "Video 2", "Audio 1", "Boom mic", "Dialogue"]);
        // "V2" is still the second track, not the one of that name
        s.execute("timeline.setTrack", json!({"track": "V2", "locked": true})).unwrap();
        let q = s.active_sequence().unwrap();
        assert!(!q.video_tracks[0].locked && q.video_tracks[1].locked);
        // tracks added below keep their number, named ones their name
        s.execute("sequence.addTracks", json!({"video": 1, "audio": 0, "videoAfter": "first"})).unwrap();
        assert_eq!(names(&s)[..3], ["Video 1", "V2", "Video 3"]);
        // saved with the project
        let dir = crate::media_test_util::tmp_dir("track-names");
        let path = dir.join("p.sutramotion").to_string_lossy().into_owned();
        s.execute("file.saveAs", json!({"path": path})).unwrap();
        s.execute("file.open", json!({"path": path, "force": true})).unwrap();
        assert_eq!(names(&s), ["Video 1", "V2", "Video 3", "Audio 1", "Boom mic", "Dialogue"]);
        // an empty name gives the default back, and the same name again is no step
        s.execute(CMD, json!({"track": "A2", "name": ""})).unwrap();
        assert_eq!(names(&s)[4], "Audio 2");
        assert_eq!(s.execute(CMD, json!({"track": "A2", "name": "Audio 2"})).unwrap()["changed"], false);
        assert_eq!(s.undo().as_deref(), Some("Rename Track"));
        assert_eq!(names(&s)[4], "Boom mic");
        for (track, name) in [(json!("V9"), "x".to_string()), (json!("V1"), "x".repeat(MAX_NAME + 1)), (json!(null), "x".to_string())] {
            assert!(s.execute(CMD, json!({"track": track, "name": name})).is_err(), "{track}");
        }
    }

    #[test]
    fn caption_tracks_have_names_too() {
        let mut s = Session::default();
        s.execute("file.newSequence", json!({"name": "S"})).unwrap();
        s.execute("captions.newTrack", json!({"format": "Subtitle"})).unwrap();
        s.execute(CMD, json!({"track": "C1", "name": "Hindi"})).unwrap();
        assert_eq!(s.active_sequence().unwrap().caption_tracks[0].name, "Hindi");
        s.undo();
        assert_ne!(s.active_sequence().unwrap().caption_tracks[0].name, "Hindi");
    }
}
