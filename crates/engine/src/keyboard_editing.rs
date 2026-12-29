//! Editing and navigation commands that exist to be pressed, for the keys of the "Sutra Motion" shortcut set the
//! Premiere-derived commands in [`crate::keyboard`] do not cover. All of them are ordinary registered commands, so any
//! set can bind them.
//!
//! | Id | What it does |
//! |---|---|
//! | `playhead.stepBack10` / `playhead.stepForward10` | Step ten frames |
//! | `timeline.duplicate` | Copies of the selected clips straight after them; later clips move right, nothing is overwritten |
//! | `timeline.toggleLockTargeted` | Lock or unlock every targeted track |
//! | `sequence.nextTab` / `sequence.prevTab` | Show the next / previous open sequence |
//! | `multicam.nextAngle` / `multicam.prevAngle` | Switch the multi-camera clip at the playhead to the next / previous angle |
//! | `effects.toggleSelected` | Bypass the effect selected in Effect Controls, or turn it on again |
//! | `effects.copy` / `effects.paste` | Copy the selected effect (else all the clip's effects); paste onto the selected clips |
//! | `effects.nextKeyframe` / `effects.prevKeyframe` | Move the playhead to the selected clips' next / previous keyframe |
//! | `effects.keyframeSelected` | Key the selected effect's animated properties at the playhead |
//!
//! Navigation and copying are editor state; everything that changes the project is one undo step.

use filmcraft_edit as edit;
use filmcraft_project::mask::MASK_PARAMS;
use filmcraft_project::{ClipId, EffectInstance, Param, TrackId, TrackItem, TrackKind};
use filmcraft_time::Tick;
use serde_json::{Value, json};

use crate::commands::{CommandSpec, bad, has_selection, has_seq, with_links};
use crate::{EngineError, Result, Session};

type Run = fn(&mut Session, &Value) -> Result<Value>;
type Enabled = fn(&Session) -> std::result::Result<(), String>;

fn spec(id: &'static str, label: &'static str, params: &'static str, enabled: Enabled, run: Run) -> CommandSpec {
    CommandSpec { id, label, menu: &[], shortcut: None, params, enabled, run, journal: true, named: crate::commands::NamedKeys::NONE }
}

fn err(message: &str) -> EngineError {
    EngineError::Other(message.into())
}

// ------------------------------------------------------------------ clips and tracks

/// Duplicate: the selected clips again, straight after the last of them. An insert edit, so later clips on the unlocked,
/// sync-locked tracks make room and none is overwritten; the copies get links and groups of their own and are selected.
fn duplicate(s: &mut Session) -> Result<Value> {
    let sel = with_links(s, &s.state.selection);
    let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let items: Vec<(TrackId, TrackItem)> =
        seq.all_tracks().flat_map(|t| t.items.iter().filter(|i| sel.contains(&i.id)).map(move |i| (t.id, i.clone()))).collect();
    let start = items.iter().map(|(_, i)| i.start).min().ok_or_else(|| err("no clips selected"))?;
    let end = items.iter().map(|(_, i)| i.end()).max().unwrap_or(start);
    let ids = s.edit_sequence("Duplicate Clips", |q, ctx, st| {
        let mut links = std::collections::HashMap::new();
        let mut groups = std::collections::HashMap::new();
        let mut placements = Vec::with_capacity(items.len());
        for (track, item) in items {
            let mut copy = item;
            copy.id = ClipId(ctx.alloc());
            copy.start += end - start;
            copy.link = copy.link.map(|l| *links.entry(l).or_insert_with(|| ctx.alloc()));
            copy.group = copy.group.map(|g| *groups.entry(g).or_insert_with(|| ctx.alloc()));
            placements.push((track, copy));
        }
        let ids = edit::insert(q, placements, ctx)?;
        if st.ripple_sequence_markers {
            crate::sequence_tools::ripple_markers(&mut q.markers, end, end - start);
        }
        st.selection.clone_from(&ids);
        Ok(ids)
    })?;
    Ok(json!({"clips": ids.iter().map(|c| c.0).collect::<Vec<_>>()}))
}

/// Lock every targeted track, or unlock them when all of them are locked already.
fn toggle_lock_targeted(s: &mut Session) -> Result<Value> {
    let targeted = s.targeting().targeted;
    let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let tracks: Vec<TrackId> = seq.all_tracks().filter(|t| targeted.contains(&t.id)).map(|t| t.id).collect();
    if tracks.is_empty() {
        return Err(err("no targeted tracks"));
    }
    let lock = !tracks.iter().filter_map(|t| seq.track(*t)).all(|t| t.locked);
    s.edit_sequence(if lock { "Lock Tracks" } else { "Unlock Tracks" }, |q, _, _| {
        for id in &tracks {
            if let Some(t) = q.track_mut(*id) {
                t.locked = lock;
            }
        }
        Ok(())
    })?;
    Ok(json!({"locked": lock, "tracks": tracks.len()}))
}

// ------------------------------------------------------------------ sequences and cameras

fn has_other_tab(s: &Session) -> std::result::Result<(), String> {
    has_seq(s)?;
    if s.state.open_sequences.len() < 2 { Err("only one sequence is open".into()) } else { Ok(()) }
}

/// Show the open sequence `step` tabs along, going round at the ends.
fn step_tab(s: &mut Session, forward: bool) -> Result<Value> {
    let open = &s.state.open_sequences;
    let at = s.state.active_sequence.and_then(|a| open.iter().position(|x| *x == a)).unwrap_or(0);
    let n = open.len();
    let next = *open.get((at + if forward { 1 } else { n.saturating_sub(1) }) % n.max(1)).ok_or(EngineError::NoSequence)?;
    s.execute("sequence.open", json!({"item": next.0}))?;
    Ok(json!({"sequence": next.0}))
}

pub(crate) fn has_multicam_at_playhead(s: &Session) -> std::result::Result<(), String> {
    has_seq(s)?;
    crate::multicam::multicam_clip_at(s, s.playhead()).map(|_| ()).ok_or_else(|| "no multi-camera clip at the playhead".into())
}

/// Switch the multi-camera clip at the playhead to the next or previous camera shown, going round at the ends.
fn step_angle(s: &mut Session, forward: bool) -> Result<Value> {
    let (_, clip) = crate::multicam::multicam_clip_at(s, s.playhead()).ok_or_else(|| err("no multi-camera clip at the playhead"))?;
    let source = s.project.sequence(clip.item).ok_or_else(|| err("the multi-camera sequence is unavailable"))?;
    // the cameras in the order the multi-camera view shows them
    let shown = source.cameras().shown_angles();
    if shown.len() < 2 {
        return Err(err("the multi-camera clip has no other camera"));
    }
    let now = clip.multicam.map_or(0, |m| m.angle as usize);
    let at = shown.iter().position(|a| *a == now).unwrap_or(0);
    let next = shown[(at + if forward { 1 } else { shown.len() - 1 }) % shown.len()];
    s.execute("multicam.switchAngle", json!({"angle": next}))
}

// ------------------------------------------------------------------ effects

/// The effect selected in Effect Controls, with its clip and its place on it.
fn selected_effect(s: &Session) -> Option<(ClipId, usize, &EffectInstance)> {
    let sel = s.state.selected_effect.as_ref()?;
    let (_, it) = s.active_sequence()?.find_item(sel.clip)?;
    let at = sel.index(&it.effects)?;
    Some((sel.clip, at, it.effects.get(at)?))
}

fn has_selected_effect(s: &Session) -> std::result::Result<(), String> {
    has_seq(s)?;
    selected_effect(s).map(|_| ()).ok_or_else(|| "select an effect in Effect Controls first".into())
}

/// The effects Copy Effects takes from the clip it copies: the selected one, else every added effect of the first
/// selected clip that has any, with that clip (its times retime the pasted keyframes).
fn effects_to_copy(s: &Session) -> Option<(TrackKind, TrackItem)> {
    let seq = s.active_sequence()?;
    let kind_of = |track: TrackId| seq.track(track).map(|t| t.kind);
    if let Some((clip, _, effect)) = selected_effect(s) {
        let (track, it) = seq.find_item(clip)?;
        return Some((kind_of(track)?, TrackItem { effects: vec![effect.clone()], ..it.clone() }));
    }
    with_links(s, &s.state.selection).into_iter().find_map(|c| {
        let (track, it) = seq.find_item(c)?;
        let effects: Vec<EffectInstance> = it.effects.iter().filter(|e| crate::clip_ops::is_attribute_effect(e)).cloned().collect();
        if effects.is_empty() { None } else { Some((kind_of(track)?, TrackItem { effects, ..it.clone() })) }
    })
}

fn can_copy_effects(s: &Session) -> std::result::Result<(), String> {
    has_seq(s)?;
    effects_to_copy(s).map(|_| ()).ok_or_else(|| "select an effect, or a clip with effects".into())
}

fn copy_effects(s: &mut Session) -> Result<Value> {
    let copied = effects_to_copy(s).ok_or_else(|| err("select an effect, or a clip with effects"))?;
    let names: Vec<String> = copied.1.effects.iter().map(|e| e.effect.clone()).collect();
    s.state.effects_clipboard = Some(copied);
    Ok(json!({"effects": names}))
}

fn can_paste_effects(s: &Session) -> std::result::Result<(), String> {
    has_selection(s)?;
    if s.state.effects_clipboard.is_some() { Ok(()) } else { Err("copy an effect first".into()) }
}

/// Paste the copied effects onto the selected clips of their kind (picture or sound). An added effect joins the clip's
/// own; Motion and the other fixed ones, which a clip has once, take the copied values. Clips on locked tracks stay.
fn paste_effects(s: &mut Session) -> Result<Value> {
    let (kind, source) = s.state.effects_clipboard.clone().ok_or_else(|| err("copy an effect first"))?;
    let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let targets: Vec<ClipId> = with_links(s, &s.state.selection)
        .into_iter()
        .filter(|c| seq.find_item(*c).and_then(|(t, _)| seq.track(t)).is_some_and(|t| t.kind == kind && !t.locked))
        .collect();
    if targets.is_empty() {
        return Err(err(if kind == TrackKind::Video { "select a video clip on an unlocked track" } else { "select an audio clip on an unlocked track" }));
    }
    s.edit_sequence("Paste Effects", |q, _, _| {
        for c in &targets {
            let Some((_, it)) = q.find_item_mut(*c) else { continue };
            let before = it.clone();
            for effect in &source.effects {
                let mut effect = effect.clone();
                crate::clip_ops::retime_effect(&mut effect, &source, &before, true);
                let fixed = effect.def().is_some_and(|d| d.intrinsic);
                match it.effects.iter().position(|e| fixed && e.effect == effect.effect) {
                    Some(at) => it.effects[at] = effect,
                    None if fixed => {}
                    None => it.effects.push(effect),
                }
            }
        }
        Ok(())
    })?;
    Ok(json!({"clips": targets.len(), "effects": source.effects.len()}))
}

fn toggle_selected_effect(s: &mut Session) -> Result<Value> {
    let (clip, index, effect) = selected_effect(s).ok_or_else(|| err("select an effect in Effect Controls first"))?;
    let enabled = !effect.enabled;
    s.execute("effects.toggleEnabled", json!({"clip": clip.0, "index": index}))?;
    Ok(json!({"enabled": enabled}))
}

// ------------------------------------------------------------------ keyframes

/// The timeline time at which `it` shows its media time `m`.
fn timeline_time(it: &TrackItem, m: Tick) -> Tick {
    it.timeline_time_of(m)
}

/// Every parameter of an effect and of its masks.
fn params(effect: &EffectInstance) -> impl Iterator<Item = &Param> {
    effect.params.values().chain(effect.masks.iter().flat_map(|m| MASK_PARAMS.iter().filter_map(|id| m.param(id))))
}

/// The frames of the keyframes in view of the keyframe keys: the selected effect's, else every effect's of the selected
/// clips, where the clip shows them.
fn keyframe_times(s: &Session) -> Vec<Tick> {
    let Some(seq) = s.active_sequence() else { return Vec::new() };
    let rate = s.sequence_rate();
    let half = Tick(rate.frame_duration().0 / 2);
    let chosen = selected_effect(s).map(|(clip, at, _)| (clip, at));
    let mut clips = with_links(s, &s.state.selection);
    if let Some((clip, _)) = chosen {
        clips = vec![clip];
    }
    let mut times: Vec<Tick> = clips
        .iter()
        .filter_map(|c| seq.find_item(*c))
        .flat_map(|(_, it)| {
            let effects = it.effects.iter().enumerate().filter(move |(i, _)| chosen.is_none_or(|(_, at)| at == *i));
            effects
                .flat_map(|(_, e)| params(e))
                .flat_map(|p| p.keyframes.iter())
                .map(move |k| timeline_time(it, k.time))
                .filter(|t| *t >= it.start && *t < it.end())
        })
        .map(|t| rate.tick_of(rate.frame_at(t + half)))
        .collect();
    times.sort_unstable();
    times.dedup();
    times
}

fn has_keyframes(s: &Session) -> std::result::Result<(), String> {
    has_seq(s)?;
    if keyframe_times(s).is_empty() { Err("the selected clips have no keyframes".into()) } else { Ok(()) }
}

/// Go to the next or previous keyframe; past the last one the playhead stays.
fn go_to_keyframe(s: &mut Session, next: bool) -> Result<Value> {
    let now = s.playhead();
    let times = keyframe_times(s);
    let found = if next { times.into_iter().find(|t| *t > now) } else { times.into_iter().rev().find(|t| *t < now) };
    if let Some(t) = found {
        s.set_playhead(t);
    }
    Ok(json!({"time": s.playhead().0, "moved": found.is_some()}))
}

/// Add a keyframe at the playhead to every animated property of the selected effect (masks included), with the value it
/// has there. Properties already keyed on this frame keep their key: unlike the stopwatch row's button, the key never
/// removes one.
fn keyframe_selected(s: &mut Session) -> Result<Value> {
    let (clip, at, effect) = selected_effect(s).ok_or_else(|| err("select an effect in Effect Controls first"))?;
    if !params(effect).any(Param::is_animated) {
        return Err(bad("effects.keyframeSelected", "turn on the stopwatch of a property first"));
    }
    let playhead = s.playhead();
    let (_, it) = s.active_sequence().and_then(|q| q.find_item(clip)).ok_or_else(|| err("no such clip"))?;
    if playhead < it.start || playhead >= it.end() {
        return Err(err("move the playhead over the clip first"));
    }
    let time = it.effect_time_at(playhead);
    // a press with nothing to add is no undo step
    if params(effect).filter(|p| p.is_animated()).all(|p| p.keyframes.iter().any(|k| k.time == time)) {
        return Ok(json!({"added": 0}));
    }
    let added = s.edit_sequence("Add Keyframe", |q, _, _| {
        let (_, it) = q.find_item_mut(clip).ok_or(edit::EditError::NoItem(clip))?;
        let effect = it.effects.get_mut(at).ok_or_else(|| err("no such effect"))?;
        let mut added = 0;
        let own = effect.params.values_mut().chain(effect.masks.iter_mut().flat_map(|m| m.params_mut()));
        for p in own.filter(|p| p.is_animated() && !p.keyframes.iter().any(|k| k.time == time)) {
            p.add_keyframe(time);
            added += 1;
        }
        Ok(added)
    })?;
    Ok(json!({"added": added}))
}

pub fn commands() -> Vec<CommandSpec> {
    vec![
        spec("playhead.stepForward10", "Step Forward Ten Frames", "{}", has_seq, |s, _| s.execute("playhead.step", json!({"frames": 10}))),
        spec("playhead.stepBack10", "Step Back Ten Frames", "{}", has_seq, |s, _| s.execute("playhead.step", json!({"frames": -10}))),
        spec("timeline.duplicate", "Duplicate Clips", "{}", has_selection, |s, _| duplicate(s)),
        spec("timeline.toggleLockTargeted", "Toggle Lock for All Targeted Tracks", "{}", has_seq, |s, _| toggle_lock_targeted(s)),
        spec("sequence.nextTab", "Show Next Sequence", "{}", has_other_tab, |s, _| step_tab(s, true)),
        spec("sequence.prevTab", "Show Previous Sequence", "{}", has_other_tab, |s, _| step_tab(s, false)),
        spec("multicam.nextAngle", "Next Camera Angle", "{}", has_multicam_at_playhead, |s, _| step_angle(s, true)),
        spec("multicam.prevAngle", "Previous Camera Angle", "{}", has_multicam_at_playhead, |s, _| step_angle(s, false)),
        spec("effects.toggleSelected", "Bypass Selected Effect", "{}", has_selected_effect, |s, _| toggle_selected_effect(s)),
        spec("effects.copy", "Copy Effects", "{}", can_copy_effects, |s, _| copy_effects(s)),
        spec("effects.paste", "Paste Effects", "{}", can_paste_effects, |s, _| paste_effects(s)),
        spec("effects.nextKeyframe", "Go to Next Keyframe", "{}", has_keyframes, |s, _| go_to_keyframe(s, true)),
        spec("effects.prevKeyframe", "Go to Previous Keyframe", "{}", has_keyframes, |s, _| go_to_keyframe(s, false)),
        spec("effects.keyframeSelected", "Add Keyframe to Selected Effect", "{}", has_selected_effect, |s, _| keyframe_selected(s)),
    ]
}
