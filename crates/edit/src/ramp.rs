//! Speed ramps after an edit: clips keep their media and take the length their ramp plays it in.
//!
//! Any command can change Speed keyframes (a dragged value, Paste Attributes, a preset, Reset), so
//! this does not belong to one of them: `Session` runs [`fit_ramped_clips`] on every sequence an edit
//! changed, inside that edit, so the keyframes and the new length are one undo step.

use filmcraft_project::{ClipId, Keyframe, MediaTime, Sequence, Track, TrackId, TrackItem, TrackKind};
use filmcraft_time::Tick;

use crate::{fades_follow_edges, transitions_stay_within_clips};

/// The clip's Speed keyframes, or none when they do not act.
fn keys(it: &TrackItem) -> &[Keyframe] {
    it.ramp_param().map_or(&[], |p| p.keyframes.as_slice())
}

/// The clip's media out point, finer than a tick.
fn media_out(it: &TrackItem) -> MediaTime {
    it.ramp_clock().map_or_else(|| it.source_out().into(), |c| c.source_out())
}

/// The media position at timeline time `t`, in playing order (a reversed clip counts down from its out
/// point) and finer than a tick.
fn position(it: &TrackItem, t: Tick) -> MediaTime {
    match it.ramp_clock() {
        Some(c) => c.position_at(t),
        None if it.reverse => Tick(it.moving_source_time_at(t).0.saturating_add(1)).into(),
        None => it.moving_source_time_at(t).into(),
    }
}

/// Timeline ticks `it` takes from media time `from` to `to`.
fn span(it: &TrackItem, from: MediaTime, to: MediaTime) -> f64 {
    it.ramp_clock().map_or_else(|| it.timeline_span(from.tick, to.tick), |c| c.timeline_span(from, to))
}

/// The room of a clip on its track: from the end of the clip before it to the start of the one after.
fn room(track: &Track, id: ClipId) -> (Tick, Tick) {
    // half the range, so that ends and lengths can still be added
    let end = Tick(Tick::MAX.0 / 2);
    let i = track.items.iter().position(|i| i.id == id).unwrap_or(0);
    let before = i.checked_sub(1).and_then(|p| track.items.get(p)).map_or(Tick::ZERO, TrackItem::end);
    (before, track.items.get(i + 1).map_or(end, |n| n.start))
}

/// Fit the clips of `after` whose Speed keyframes changed since `before`: the media in and out points
/// stay, the start stays, and the end moves to where the ramp plays the last of that media. Nothing
/// ripples: a clip that would run into the next one ends where that starts, on fewer frames.
///
/// Linked partners (a clip's sound) on unlocked tracks take the same ramp at the same moments and are
/// fitted to it, so picture and sound stay in sync; a partner at another constant speed or direction
/// was not in sync and is left alone, as are clips on locked tracks.
///
/// `reference` is the sequence before the whole gesture. While a keyframe is dragged, each step is an
/// edit of its own: measured from the step before, a clip that was cut short by its neighbour on the
/// way would not grow back when the drag returns. For a single edit it is `before`.
pub fn fit_ramped_clips(before: &Sequence, reference: &Sequence, after: &mut Sequence) {
    if !after.all_tracks().chain(before.all_tracks()).any(|t| t.items.iter().any(TrackItem::is_ramped)) {
        return;
    }
    let changed: Vec<(TrackId, ClipId)> = after
        .all_tracks()
        .flat_map(|t| t.items.iter().map(|i| (t.id, i)))
        .filter(|(_, i)| {
            before.find_item(i.id).is_some_and(|(_, old)| {
                // an edit that also set the length or the media has said what it wants
                (old.item, old.duration, old.source_in, old.speed) == (i.item, i.duration, i.source_in, i.speed) && keys(old) != keys(i)
            })
        })
        .map(|(t, i)| (t, i.id))
        .collect();
    let frame = after.settings.frame_rate.frame_duration();
    let mut done: Vec<ClipId> = changed.iter().map(|c| c.1).collect();
    for (tid, id) in changed {
        let Some(was) = origin(before, reference, id) else { continue };
        let Some(track) = after.track_mut(tid) else { continue };
        let (_, next) = room(track, id);
        let Some(it) = track.item_mut(id) else { continue };
        let whole = span(it, MediaTime { tick: it.source_in, frac: it.source_in_frac }, media_out(was));
        it.duration = Tick(whole.round() as i64).max(frame).min(next - it.start);
        let lead = it.clone();
        settle(track, id, frame);
        for (ptid, partner) in partners(after, &lead, &done) {
            done.push(partner);
            let Some(was_partner) = origin(before, reference, partner) else { continue };
            // (a remixed sound plays its own plan: no speed applies to it)
            let remixed = was_partner.effect("remix").is_some_and(|e| e.enabled);
            if remixed || (was_partner.speed, was_partner.reverse) != (was.speed, was.reverse) {
                continue;
            }
            if let Some(track) = after.track_mut(ptid) {
                follow(track, partner, was_partner, was, &lead, frame);
                settle(track, partner, frame);
            }
        }
    }
}

/// The clip as the gesture found it (see [`fit_ramped_clips`]), unless an earlier step of the gesture
/// did more to it than change its ramp.
fn origin<'a>(before: &'a Sequence, reference: &'a Sequence, id: ClipId) -> Option<&'a TrackItem> {
    let (_, now) = before.find_item(id)?;
    let same = |r: &&TrackItem| (r.item, r.speed, r.reverse) == (now.item, now.speed, now.reverse);
    Some(reference.find_item(id).map(|(_, r)| r).filter(same).unwrap_or(now))
}

/// Linked partners of `lead` on other, unlocked tracks that are not in `done`.
fn partners(seq: &Sequence, lead: &TrackItem, done: &[ClipId]) -> Vec<(TrackId, ClipId)> {
    let Some(link) = lead.link else { return Vec::new() };
    seq.all_tracks()
        .filter(|t| !t.locked)
        .flat_map(|t| t.items.iter().filter(|i| i.link == Some(link) && i.id != lead.id && !done.contains(&i.id)).map(|i| (t.id, i.id)))
        .collect()
}

/// Give a linked partner the ramp of `lead` and place it so that the two still show and play together
/// what they did at the lead's start (`was_lead`, `was`: both as they were).
fn follow(track: &mut Track, id: ClipId, was: &TrackItem, was_lead: &TrackItem, lead: &TrackItem, frame: Tick) {
    let (lo, hi) = room(track, id);
    let sound = track.kind == TrackKind::Audio;
    let Some(it) = track.item_mut(id) else { return };
    // the partner's media can be counted from another zero (a separate recorder): the keyframes move
    // by the distance between what the two showed at the same moment
    let meet = position(was, was_lead.start);
    let shift = meet.tick - position(was_lead, was_lead.start).tick;
    let ramp = lead.effect("time_remap").cloned().map(|mut e| {
        if let Some(p) = e.param_mut("speed") {
            p.keyframes.iter_mut().for_each(|k| k.time += shift);
        }
        e
    });
    let at = it.effects.iter().position(|e| e.effect == "time_remap");
    match (at, ramp) {
        // a sound clip has the effect only while a ramp drives it
        (Some(i), Some(e)) if sound && !e.is_animated() => {
            it.effects.remove(i);
        }
        (Some(i), Some(e)) => it.effects[i] = e,
        (None, Some(e)) if e.is_animated() => it.effects.push(e),
        _ => {}
    }
    // from the media both met at, out to the partner's own ends
    (it.source_in, it.source_in_frac) = (was.source_in, was.source_in_frac);
    let (first, last) = (MediaTime { tick: was.source_in, frac: was.source_in_frac }, media_out(was));
    let lead_in = if it.reverse { span(it, meet, last) } else { span(it, first, meet) };
    let start = Tick(lead.start.0.saturating_sub(lead_in.round() as i64));
    let end = Tick(start.0.saturating_add((span(it, first, last).round() as i64).max(1)));
    // what fits between its neighbours, at least a frame
    let from = start.clamp(lo, Tick((hi - frame).0.max(lo.0)));
    let to = end.min(hi).max(from + frame.min(hi - from));
    it.start = start;
    it.duration = end - start;
    let (cut_head, cut_tail) = (from - start, end - to);
    it.advance_in(if it.reverse { cut_tail } else { cut_head });
    it.start = from;
    it.duration = to - from;
}

/// Order the track again and keep fades and transitions on the clip's new edges.
fn settle(track: &mut Track, id: ClipId, frame: Tick) {
    track.sort();
    fades_follow_edges(track, id);
    transitions_stay_within_clips(track, id, frame);
}

#[cfg(test)]
mod tests;
