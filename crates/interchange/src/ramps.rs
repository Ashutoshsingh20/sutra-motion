//! Speed ramps (Time Remapping keyframes) in exports. No writer here has a place for them, so the
//! clips are written at the constant speed that plays the same media in the same time, and the report
//! names them: the cuts are right, the frames between them are not.

use std::borrow::Cow;
use std::sync::Arc;

use filmcraft_project::{ItemId, ItemKind, Project, TrackItem};

use crate::Report;

/// Clips one report note names.
const NAMED: usize = 5;

/// The ramped clips of `sequence` and the sequences nested in it.
fn ramped(project: &Project, sequence: ItemId) -> Vec<&TrackItem> {
    let written = crate::timeline_model::written_sequences(project, sequence);
    written.into_iter().filter_map(|id| project.sequence(id)).flat_map(|q| q.all_tracks().flat_map(|t| &t.items)).filter(|i| i.is_ramped()).collect()
}

/// The constant speed that plays the clip's media in its length.
fn average_speed(it: &TrackItem) -> f64 {
    let media = (it.source_out() - it.source_in).0 as f64 / it.duration.0.max(1) as f64;
    if it.speed < 0.0 { -media } else { media }
}

/// `project` with every ramp under `sequence` replaced by its average speed, and a warning that says so.
pub(crate) fn averaged<'a>(project: &'a Project, sequence: ItemId, report: &mut Report) -> Cow<'a, Project> {
    let clips = ramped(project, sequence);
    if clips.is_empty() {
        return Cow::Borrowed(project);
    }
    // a picture and its sound share a ramp and usually a name: say it once
    let mut named: Vec<String> = clips.iter().map(|it| format!("\"{}\" at {:.1} %", it.name, average_speed(it).abs() * 100.0)).collect();
    named.sort();
    named.dedup();
    let more = named.len().saturating_sub(NAMED);
    named.truncate(NAMED);
    let more = if more > 0 { format!(" and {more} more") } else { String::new() };
    report.warn(format!(
        "This format cannot carry speed ramps (Time Remapping keyframes). Written at a constant average speed instead: {}{more}. The cuts are unchanged; the frames between them differ. Use a Sutra Motion project to keep the ramps.",
        named.join(", ")
    ));
    let mut p = project.clone();
    for id in crate::timeline_model::written_sequences(project, sequence) {
        let Some(ItemKind::Sequence(q)) = p.items.get_mut(&id).map(|i| &mut i.kind) else { continue };
        for it in Arc::make_mut(q).all_tracks_mut().flat_map(|t| t.items.iter_mut()).filter(|i| i.is_ramped()) {
            it.speed = average_speed(it);
            it.source_in_frac = 0.0;
            if let Some(speed) = it.effect_mut("time_remap").and_then(|e| e.param_mut("speed")) {
                speed.keyframes.clear();
            }
        }
    }
    Cow::Owned(p)
}

/// OTIO keeps Sutra Motion's own effects as metadata, ramps included, but no other program reads
/// them: warn, and leave the project as it is so that it reads back the same.
pub(crate) fn warn_private(project: &Project, sequence: ItemId, report: &mut Report) {
    let n = ramped(project, sequence).len();
    if n > 0 {
        report.warn(format!(
            "Speed ramps (Time Remapping keyframes) on {n} clip(s) are written as Sutra Motion metadata: other programs play these clips without the ramp, at their constant speed."
        ));
    }
}
