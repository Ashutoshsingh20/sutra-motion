//! What the shared timeline model has no place for in a Premiere project, carried from the document itself: caption
//! tracks, and the words of text graphics.
//!
//! A text graphic's font, size and place are not read by `craft-prproj`, so its words come in as an ordinary text layer
//! in the lower third, and the report says so.

use std::collections::HashMap;

use craft_prproj::Document;
use craft_timeline::interchange as shared;
use filmcraft_geom::Vec2;
use filmcraft_project::{self as film, ClipId, ItemId, ItemKind, caption::Caption, caption::CaptionFormat, caption::CaptionTrack, graphic};
use filmcraft_time::Tick;

/// The size of imported text and how far down its line stands, as shares of the picture's height.
const TEXT_SIZE: f64 = 0.07;
const TEXT_LINE: f64 = 0.82;
/// Centred lines, in a text layer's Alignment.
const CENTRED: u32 = 1;

/// The text of every graphic clip: by the item its placeholder plays, which no other clip shares.
pub(crate) fn graphic_texts(project: &shared::Project) -> HashMap<u64, String> {
    let sequences = project.items.values().filter_map(|i| if let shared::ItemKind::Sequence(s) = &i.kind { Some(s) } else { None });
    let mut out = HashMap::new();
    for clip in sequences.flat_map(|s| s.video_tracks.iter().flat_map(|t| &t.items)) {
        let text = clip.ext.as_deref().and_then(|e| serde_json::from_str::<serde_json::Value>(e).ok()).and_then(|v| v["prproj"]["text"].as_str().map(clean));
        if let Some(text) = text.filter(|t| !t.is_empty()) {
            out.insert(clip.item.0, text);
        }
    }
    out
}

/// Premiere ends lines with a carriage return, and text layers with a zero.
fn clean(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n").trim_matches(|c: char| c == '\0' || c.is_whitespace()).to_string()
}

/// Turn the placeholders of `texts` into text graphics with those words.
pub(crate) fn text_graphics(project: &mut film::Project, texts: &HashMap<u64, String>, report: &mut crate::Report) {
    let mut made = 0;
    for (id, text) in texts {
        let Some(item) = project.items.get_mut(&ItemId(*id)) else { continue };
        let ItemKind::AdjustmentLayer { width, height, rate, .. } = item.kind else { continue };
        item.kind = ItemKind::Graphic { width, height, rate };
        let mut layer =
            graphic::new_text_layer(text, Vec2::new(f64::from(width) * 0.5, f64::from(height) * TEXT_LINE), (f64::from(height) * TEXT_SIZE).round());
        layer.params.insert("align".into(), film::Param::new(film::ParamValue::Choice(CENTRED)));
        let layers = [layer];
        for sequence in project.items.values_mut() {
            let ItemKind::Sequence(q) = &mut sequence.kind else { continue };
            if !q.video_tracks.iter().any(|t| t.items.iter().any(|c| c.item.0 == *id)) {
                continue;
            }
            for clip in std::sync::Arc::make_mut(q).video_tracks.iter_mut().flat_map(|t| &mut t.items).filter(|c| c.item.0 == *id) {
                clip.effects.extend(layers.iter().cloned());
                graphic::ensure_layer_uids(&mut clip.effects);
                made += 1;
            }
        }
    }
    if made > 0 {
        report.push_n(
            crate::Level::Warning,
            "text graphics are imported with their words only: check their font, size and place, which are not read".to_string(),
            made,
        );
    }
}

/// Add the document's caption tracks to the sequences made from it.
pub(crate) fn captions(document: &Document, project: &mut film::Project, report: &mut crate::Report) {
    // a sequence is found by its name; of several with one name, in the order they were made in
    let mut by_name: HashMap<String, Vec<ItemId>> = HashMap::new();
    let mut ids: Vec<ItemId> = project.items.iter().filter(|(_, i)| matches!(i.kind, ItemKind::Sequence(_))).map(|(id, _)| *id).collect();
    ids.sort();
    for id in ids {
        if let Some(item) = project.items.get(&id) {
            by_name.entry(item.name.clone()).or_default().push(id);
        }
    }
    let mut taken: HashMap<&str, usize> = HashMap::new();
    let (mut tracks, mut empty) = (0, 0);
    for sequence in &document.sequences {
        let nth = taken.entry(sequence.name.as_str()).or_default();
        let id = by_name.get(&sequence.name).and_then(|ids| ids.get(*nth)).copied();
        *nth += 1;
        for track in sequence.tracks.iter().filter(|t| t.kind == "caption") {
            let mut lines: Vec<(Tick, Tick, String)> = Vec::new();
            for item in &track.items {
                let text = item.text.as_deref().map(clean).unwrap_or_default();
                if text.is_empty() {
                    empty += 1;
                } else if item.end > item.start {
                    lines.push((item.start, item.end, text));
                }
            }
            lines.sort_by_key(|l| l.0);
            // captions of one track do not overlap
            for i in 1..lines.len() {
                let next = lines[i].0;
                if let Some(before) = lines.get_mut(i - 1) {
                    before.1 = before.1.min(next);
                }
            }
            lines.retain(|l| l.1 > l.0);
            let (Some(id), false) = (id, lines.is_empty()) else { continue };
            let track_id = film::TrackId(project.alloc_id());
            let captions = lines
                .into_iter()
                .map(|(start, end, text)| Caption {
                    id: ClipId(project.alloc_id()),
                    start,
                    duration: end - start,
                    text,
                    speaker: None,
                    cue_id: None,
                    settings: String::new(),
                })
                .collect();
            let Some(q) = project.sequence_mut(id) else { continue };
            let name = track.name.clone().filter(|n| !n.is_empty()).unwrap_or_else(|| format!("Subtitle {}", q.caption_tracks.len() + 1));
            let mut made = CaptionTrack::new(track_id, name, CaptionFormat::Subtitle);
            (made.enabled, made.locked, made.captions) = (!track.muted, track.locked, captions);
            q.caption_tracks.push(made);
            tracks += 1;
        }
    }
    if tracks > 0 {
        report.push_n(crate::Level::Info, "caption tracks are imported with their words and times; their style is this app's own".to_string(), tracks);
    }
    if empty > 0 {
        report.push_n(crate::Level::Warning, "captions without readable text were left out".to_string(), empty);
    }
}
